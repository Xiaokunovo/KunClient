#include "kc/auth/AuthSession.h"

#include "kc/config/AppStatePaths.h"
#include "kc/config/ClientConfig.h"
#include "kc/net/ApiClient.h"

#include <QByteArray>
#include <QCoreApplication>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJsonDocument>
#include <QJsonObject>
#include <QJsonValue>
#include <QSaveFile>
#include <QThread>
#include <QTimeZone>

#include <utility>

namespace kc::auth {

namespace {

// ─────────────────────────────────────────────────────────────────────────────
//  落盘格式
//
//  文件里存的是 `KC1.<base64>` —— 一个 ASCII 文本文件，内容 = (固定密钥 XOR 后的
//  UTF-8 JSON) 再 Base64。**这不是加密**（理由见头文件顶部那段）：密钥就写在下面，
//  任何人都能还原。它只保证 `notepad login.dat` 看不到明文 token，
//  以及「随手 grep 一下 token」不会命中。真正的防护是目录 ACL + 本来就不存密码。
//
//  为什么带 "KC1." 前缀：① 一眼看出是本格式，② 将来真换成 DPAPI/CNG 时能靠版本号
//  区分新旧文件并做迁移读取，③ 老版本（C# DPAPI 写的二进制 base64）读到时会因为
//  Base64 解码后不是合法 JSON 而被当成损坏文件清掉 —— 这是**预期**行为：
//  跨实现迁移不可能，重新登录一次即可（宁可重新登录，也不要把解析不出的东西留在盘上）。
// ─────────────────────────────────────────────────────────────────────────────
constexpr char kFileMagic[] = "KC1.";

// 登录 in-flight 标志的自愈超时。取 60s：握手 + 登录各一次请求，正常几秒内必回；
// 留足余量是为了不误杀「网速慢但还在跑」的请求。超过这个时间就认为上一次已经死了
// （回调永远不来），允许新的登录尝试 —— 否则用户会被永久锁在「正在登录…」。
constexpr qint64 kLoginInFlightTimeoutMs = 60 * 1000;

// 固定 XOR 密钥。**故意写成 static 而不是内联字面量**：内联会让它在每个编译单元
// 各存一份，改密钥要改多处。长度 32 是随手定的，与 JSON 的重复周期无关（XOR 流本身
// 是按位置循环的，短密钥长文本也能被频率分析，反正它本来就不是加密）。
const QByteArray& xorKey()
{
    static const QByteArray key = QByteArrayLiteral("KunClient-login-state-obfuscation-key");
    return key;
}

/// 就地 XOR（加解密同一个动作，XOR 自反）。**只做 XOR**，编码在外面各自负责 ——
/// 把 Base64 混进来会让「加密」和「解密」互相抵消不掉（踩过：解密等于再加密一次）。
void xorInPlace(QByteArray& data)
{
    const QByteArray& key = xorKey();
    for (int i = 0; i < data.size(); ++i) {
        data[i] = static_cast<char>(data.at(i) ^ key.at(i % key.size()));
    }
}

/// 明文 → 文件内容：XOR 后 Base64（Base64 是为了让文件是可读 ASCII，能进 QSaveFile /
/// 不会被编辑器当二进制改写）。
QByteArray obfuscate(const QByteArray& plain)
{
    QByteArray out = plain;
    xorInPlace(out);
    return out.toBase64();
}

/// 文件内容 → 明文：Base64 解出来再 XOR。
QByteArray deobfuscate(const QByteArray& encoded)
{
    QByteArray raw = QByteArray::fromBase64(encoded);
    xorInPlace(raw);
    return raw;
}

/// 从 JSON 里取字符串字段（不存在 / 类型不对都返回空串，不让 tostring 造出 "undefined"）。
QString jsonStr(const QJsonObject& o, const char* key)
{
    const QJsonValue v = o.value(QLatin1String(key));
    return v.isString() ? v.toString() : QString();
}

/// 当前 Unix 毫秒。用它而不是 QDateTime::currentDateTime() 算差值：
/// 到期时间要跨「本机时区变化 / 夏令时」保持稳定，UTC 毫秒是唯一无歧义的表示。
qint64 nowMs()
{
    return QDateTime::currentDateTimeUtc().toMSecsSinceEpoch();
}

/// 角色 key → 中文名。与服务端 ROLE_LABEL 同源（_archive/server/server.js:1022）。
/// 认不出来的角色原样返回 key —— 服务端加了新角色时至少能看到它叫什么，
/// 而不是显示成「普通用户」（那会让管理员以为自己的权限丢了）。
QString roleLabelOf(const QString& role)
{
    const QString r = role.trimmed().toLower();
    if (r == QLatin1String("user")) return QString::fromUtf8("普通用户");
    if (r == QLatin1String("subscriber")) return QString::fromUtf8("订阅用户");
    if (r == QLatin1String("admin")) return QString::fromUtf8("管理员");
    if (r == QLatin1String("developer")) return QString::fromUtf8("开发者");
    return role;
}

} // namespace

QString AuthSession::s_dirOverride;

// ─────────────────────────────────────────────────────────────────────────────

AuthSession& AuthSession::instance()
{
    // 函数内静态：C++11 起初始化是线程安全的，且只在首次使用时构造 ——
    // 放在全局对象里会在 QApplication 之前构造，QNetworkAccessManager 拿不到事件循环。
    static AuthSession s;
    return s;
}

AuthSession::AuthSession()
{
    m_api = std::make_unique<net::ApiClient>();

    // 服务器地址统一走 ClientConfig（环境变量 / 用户配置 / 内嵌默认值）。
    // 🔴 不硬编码域名：登录框允许用户改服务器（自建 / 内网），写死就等于那个开关失效。
    m_api->setBaseUrl(ClientConfig::ServerUrl());
}

AuthSession::~AuthSession() = default;

QString AuthSession::storagePath()
{
    if (!s_dirOverride.isEmpty()) {
        return QDir(s_dirOverride).filePath(QStringLiteral("login.dat"));
    }
    // AppStatePaths::Combine 指向 %LOCALAPPDATA%\KunClientState（会在退出清理时保留）。
    return AppStatePaths::Combine(QStringLiteral("login.dat"));
}

void AuthSession::setDirForTest(const QString& dir)
{
    s_dirOverride = dir;
}

// ── 状态 ─────────────────────────────────────────────────────────────────────

bool AuthSession::isLoggedIn() const
{
    if (m_token.isEmpty()) return false;
    // 到期时间未知（老版本写入的 / 服务端没下发 expiresIn）→ 不拦，交给服务端的 401。
    // 这里判过期只是为了「早点把登录框弹出来」，误判的代价（多输一次密码）
    // 比漏判（拿死 token 反复 401）小，但两者都不该影响真正发出去的请求。
    if (!m_expiresAt.isValid()) return true;
    return m_expiresAt.toMSecsSinceEpoch() > nowMs();
}

QString AuthSession::authorizationHeader() const
{
    // 空 token 返回空串而不是 "Bearer "：调用方据此判断「根本没登录」，
    // 不至于把 "Bearer " 发出去让服务端回 TOKEN_INVALID（掩盖真正的问题）。
    return m_token.isEmpty() ? QString() : (QStringLiteral("Bearer ") + m_token);
}

QString AuthSession::roleLabel() const
{
    return roleLabelOf(m_role);
}

QString AuthSession::vipLevel() const
{
    return jsonStr(m_entitlement, "vipLevel");
}

QString AuthSession::vipLevelLabel() const
{
    // 与服务端 VIP_LEVEL_LABEL 同源（server.js:2556）。
    const QString level = vipLevel().trimmed().toLower();
    if (level == QLatin1String("normal")) return QString::fromUtf8("普通用户");
    if (level == QLatin1String("vip")) return QString::fromUtf8("高级会员");
    if (level == QLatin1String("svip")) return QString::fromUtf8("特权会员");
    return QString();
}

QString AuthSession::vipExpireAt() const
{
    return jsonStr(m_entitlement, "vipExpireAt");
}

bool AuthSession::licensed() const
{
    // 字段缺失 → 按 true。服务端没给结论时拦人只会造成「莫名其妙用不了」，
    // 而真正的授权判断在服务端，它会给 403。
    const QJsonValue v = m_entitlement.value(QLatin1String("licensed"));
    return v.isBool() ? v.toBool() : true;
}

QString AuthSession::entitlementReason() const
{
    return jsonStr(m_entitlement, "reason");
}

void AuthSession::updateEntitlement(const QJsonObject& entitlement, bool persist)
{
    // 只替换权益对象。token / 用户名 / 角色 / 到期时间都由登录流程与 logout()
    // 管理，这里不碰 —— 否则一次订阅刷新就可能把登录态写成半截。
    m_entitlement = entitlement;

    // 没有 token 时 saveToDisk() 本来就会拒绝写入（防止半截登录态落盘），
    // 这里不用重复判断；persist=false 是「登录响应里的权益只需进内存」的场景。
    if (persist) saveToDisk();
}

// ── 登录 ─────────────────────────────────────────────────────────────────────

void AuthSession::login(const QString& username, const QString& password, LoginCallback done)
{
    // 默认记住登录态：设置页的「登录」入口依赖它（否则每次重启都要重新输密码）。
    // 登录框的「记住登录状态」未勾选时会走三参重载传 false。
    login(username, password, true, std::move(done));
}

void AuthSession::login(const QString& username, const QString& password, bool remember,
                        LoginCallback done)
{
    const QString user = username.trimmed();

    // ── 本地校验：不发请求就知道结果的，别浪费一次网络往返（也少一次撞库计数）──
    if (user.isEmpty() || password.isEmpty()) {
        LoginResult r;
        r.outcome = LoginOutcome::Invalid;
        r.message = QString::fromUtf8("请输入用户名和密码");
        if (done) done(r);
        return;
    }

    // 防重复提交：登录按钮 + 回车可能连点两下，两次请求会让「先到的结果」被后到的覆盖
    // （服务端可能因此记两次登录日志，也白白消耗防撞库额度）。
    //
    // 🔴 但 in-flight 标志必须能自己解开：网络卡死 / 服务端不回包时回调可能永远不来，
    //    没有超时的话这个标志会把**本次进程内所有后续登录**全挡掉，症状是
    //    「第一次登录转圈后再也点不动」。所以超过上限就当作上一次已死、放行这次。
    //
    //    ⚠️ 放行之后**必须**让旧请求的回调作废：光解开标志是不够的，旧请求的回调
    //    仍可能在几秒后到达，那时它会 applyLogin(旧账号) 并把 m_loginInFlight 置回
    //    false —— 结果是「新登录还在跑，界面却已经变成上一个账号」。
    //    所以每次真正发起登录都把 m_loginGeneration +1，回调里比对代次，
    //    过气的尝试整份丢弃（见 sendAuthRequest）。
    if (m_loginInFlight && (nowMs() - m_loginStartedMs) < kLoginInFlightTimeoutMs) {
        LoginResult r;
        r.outcome = LoginOutcome::Invalid;
        r.message = QString::fromUtf8("正在登录，请稍候");
        if (done) done(r);
        return;
    }

    // 🔴 ApiClient 非线程安全（QNetworkAccessManager 绑定创建它的线程）。
    //    从别的线程调就排队回 UI 线程，而不是在这里硬跑 —— 后者会静默写坏 socket，
    //    症状是「偶发登录卡死」，极难排查。
    QThread* uiThread = qApp ? qApp->thread() : QThread::currentThread();
    if (QThread::currentThread() != uiThread) {
        QMetaObject::invokeMethod(
            qApp,
            [this, user, password, remember, done = std::move(done)]() mutable {
                login(user, password, remember, std::move(done));
            },
            Qt::QueuedConnection);
        return;
    }

    m_loginInFlight = true;
    m_loginStartedMs = nowMs();
    const quint64 gen = ++m_loginGeneration;

    // 服务器地址可能在登录框里被改过（写进用户级软配置），每次登录都重读一遍，
    // 免得用户改完地址还得重启程序才生效。
    m_api->setBaseUrl(ClientConfig::ServerUrl());

    // 密码登录的请求体。app=client 让服务端把登录记成「客户端」而不是官网控制台，
    // 也用于登录通知邮件（密钥 / 邮箱登录同款字段）。
    const QJsonObject body{
        { QStringLiteral("username"), user },
        { QStringLiteral("password"), password },
        { QStringLiteral("app"), QStringLiteral("client") },
    };
    sendAuthRequest(QStringLiteral("/api/v2/login"), body, remember, std::move(done), gen);
}

void AuthSession::loginWithKey(const QString& key, bool remember, LoginCallback done)
{
    const QString normalized = key.trimmed();
    if (normalized.isEmpty()) {
        LoginResult r;
        r.outcome = LoginOutcome::Invalid;
        r.message = QString::fromUtf8("请输入密钥");
        if (done) done(r);
        return;
    }

    // 与密码登录共用同一套「防重复提交 + 代次」闸门：密钥登录同样会消耗服务端的
    // 登录限流额度，连点两下没有意义。
    if (m_loginInFlight && (nowMs() - m_loginStartedMs) < kLoginInFlightTimeoutMs) {
        LoginResult r;
        r.outcome = LoginOutcome::Invalid;
        r.message = QString::fromUtf8("正在登录，请稍候");
        if (done) done(r);
        return;
    }

    QThread* uiThread = qApp ? qApp->thread() : QThread::currentThread();
    if (QThread::currentThread() != uiThread) {
        QMetaObject::invokeMethod(
            qApp,
            [this, normalized, remember, done = std::move(done)]() mutable {
                loginWithKey(normalized, remember, std::move(done));
            },
            Qt::QueuedConnection);
        return;
    }

    m_loginInFlight = true;
    m_loginStartedMs = nowMs();
    const quint64 gen = ++m_loginGeneration;
    m_api->setBaseUrl(ClientConfig::ServerUrl());

    const QJsonObject body{
        { QStringLiteral("key"), normalized },
        { QStringLiteral("app"), QStringLiteral("client") },
    };
    sendAuthRequest(QStringLiteral("/api/v2/auth/key-login"), body, remember, std::move(done), gen);
}

void AuthSession::loginWithEmailCode(const QString& email, const QString& code, bool remember,
                                     LoginCallback done)
{
    const QString mail = email.trimmed();
    const QString codeText = code.trimmed();
    if (mail.isEmpty() || codeText.isEmpty()) {
        LoginResult r;
        r.outcome = LoginOutcome::Invalid;
        r.message = QString::fromUtf8("请输入邮箱和验证码");
        if (done) done(r);
        return;
    }

    if (m_loginInFlight && (nowMs() - m_loginStartedMs) < kLoginInFlightTimeoutMs) {
        LoginResult r;
        r.outcome = LoginOutcome::Invalid;
        r.message = QString::fromUtf8("正在登录，请稍候");
        if (done) done(r);
        return;
    }

    QThread* uiThread = qApp ? qApp->thread() : QThread::currentThread();
    if (QThread::currentThread() != uiThread) {
        QMetaObject::invokeMethod(
            qApp,
            [this, mail, codeText, remember, done = std::move(done)]() mutable {
                loginWithEmailCode(mail, codeText, remember, std::move(done));
            },
            Qt::QueuedConnection);
        return;
    }

    m_loginInFlight = true;
    m_loginStartedMs = nowMs();
    const quint64 gen = ++m_loginGeneration;
    m_api->setBaseUrl(ClientConfig::ServerUrl());

    const QJsonObject body{
        { QStringLiteral("email"), mail },
        { QStringLiteral("code"), codeText },
        { QStringLiteral("app"), QStringLiteral("client") },
    };
    sendAuthRequest(QStringLiteral("/api/v2/auth/code-login"), body, remember, std::move(done),
                    gen);
}

void AuthSession::requestEmailCode(const QString& email, CodeCallback done)
{
    const QString mail = email.trimmed();
    if (mail.isEmpty()) {
        if (done) done(false, QString::fromUtf8("请输入邮箱"));
        return;
    }

    QThread* uiThread = qApp ? qApp->thread() : QThread::currentThread();
    if (QThread::currentThread() != uiThread) {
        QMetaObject::invokeMethod(
            qApp,
            [this, mail, done = std::move(done)]() mutable {
                requestEmailCode(mail, std::move(done));
            },
            Qt::QueuedConnection);
        return;
    }

    m_api->setBaseUrl(ClientConfig::ServerUrl());
    // /api/v2/auth/send-code 也在服务端 SIG_REQUIRED_PATHS 里：先握手再发码。
    m_api->handshake([this, mail, done = std::move(done)](bool hsOk, const QString& hsErr) mutable {
        if (!hsOk) {
            if (done) {
                done(false, hsErr.isEmpty() ? QString::fromUtf8("无法连接服务器") : hsErr);
            }
            return;
        }
        const QJsonObject body{
            { QStringLiteral("email"), mail },
            // 本客户端只发「登录验证码」；注册页已按用户要求移除，不再传 register。
            { QStringLiteral("type"), QStringLiteral("login") },
            { QStringLiteral("app"), QStringLiteral("client") },
        };
        m_api->post(QStringLiteral("/api/v2/auth/send-code"),
                    QJsonDocument(body).toJson(QJsonDocument::Compact),
                    [done = std::move(done)](const net::ApiResult& res) mutable {
            if (!done) return;
            if (res.ok) {
                done(true, QString());
                return;
            }
            done(false, res.error.isEmpty()
                            ? QString::fromUtf8("验证码发送失败，请稍后重试")
                            : res.error);
        });
    });
}

void AuthSession::sendAuthRequest(const QString& path, const QJsonObject& body, bool remember,
                                  LoginCallback done, quint64 gen, bool retried)
{
    // 这次尝试是否已经过气（用户超时后重试 / 主动登出 / 被服务端踢下线）。
    // 过气就什么都不做：不写内存态、不落盘、不回调。
    const auto stale = [this, gen] { return gen != m_loginGeneration; };

    // 先握手再登录：这些端点在服务端 SIG_REQUIRED_PATHS 里，没有签名会话
    // 一律 401 SIG_REQUIRED（看起来像「客户端版本过旧」，实际是没握手）。
    m_api->handshake([this, path, body, remember, done = std::move(done),
                      stale, gen, retried](bool hsOk, const QString& hsErr) mutable {
        if (stale()) return;
        if (!hsOk) {
            m_loginInFlight = false;
            LoginResult r;
            r.outcome = LoginOutcome::Network;
            // 握手失败原因可能是「服务器地址为空」「请求太频繁」—— ApiClient 给的
            // 已经是中文（429 还带了要等多久），直接用；只在它空着时兜底。
            r.message = hsErr.isEmpty() ? QString::fromUtf8("无法连接服务器") : hsErr;
            if (done) done(r);
            return;
        }

        m_api->post(path, QJsonDocument(body).toJson(QJsonDocument::Compact),
                    [this, path, body, remember, done = std::move(done), stale,
                     gen, retried](const net::ApiResult& res) mutable {
            // 🔴 代次检查放最前面：这是「旧回调覆盖新登录」的唯一防线。
            if (stale()) return;

            if (res.ok) {
                QJsonObject data;
                LoginResult r = parseSuccessBody(res.body, &data);
                if (r.ok()) {
                    m_loginInFlight = false;
                    applyLogin(r, data, remember);
                    if (done) done(r);
                    return;
                }
                // 200 但 data 不完整 —— 当协议错误处理（见 parseSuccessBody 注释）。
                m_loginInFlight = false;
                if (done) done(r);
                return;
            }

            // ── 签名会话问题：重握手一次再试 ─────────────────────────────────
            // 服务端重启 / 会话过期后，用户点登录只会看到一次 SIG_* 失败，而且
            // **每次重试都一样**，因为下一次登录复用的还是同一个已死的 m_sid。
            //
            // 只重试一次：SIG_INVALID / SIG_REPLAY 这类是协议实现问题，重握手也
            // 救不回来，无限重试只会把 30 次/小时的握手额度烧光。而 SIG_REQUIRED /
            // SIG_SESSION_EXPIRED / SIG_EXPIRED 是典型的「会话没了」，换个新会话就能过。
            if (!retried
                && (res.errorCode == QLatin1String("SIG_SESSION_EXPIRED")
                    || res.errorCode == QLatin1String("SIG_REQUIRED")
                    || res.errorCode == QLatin1String("SIG_EXPIRED"))) {
                // done 已经 move 进来，转交给重试分支；回调里仍用同一个 gen，
                // 所以这期间若用户重试/登出，重试结果同样会被判为过气而丢弃。
                sendAuthRequest(path, body, remember, std::move(done), gen, /*retried=*/true);
                return;
            }

            // ── 传输层瞬时失败：原样再发一次 ─────────────────────────────────
            // httpStatus <= 0 表示请求根本没拿到 HTTP 响应 —— 典型是用户报的
            // 「Connection closed」：TLS 建好之后对端/中间设备把连接掐了，或者
            // 弱网超时。这类失败**下一次几乎都会成功**，重试一次远比直接甩一句
            // 错误给用户好；也避免用户手动重试时又把 20 次/10 分钟 的额度烧一格。
            //
            // 🔴 只重试一次，且必须有「不重试」的边界：
            //    · 已经有 HTTP 状态码（4xx/5xx）⇒ 服务端明确表态，重试无意义；
            //    · 地址为空 / 域名解析失败 ⇒ 重试也还是失败，不如立刻报错。
            if (!retried && res.httpStatus <= 0 && !res.error.isEmpty()
                && !res.error.contains(QStringLiteral("找不到服务器"))
                && !res.error.contains(QStringLiteral("地址为空"))) {
                sendAuthRequest(path, body, remember, std::move(done), gen, /*retried=*/true);
                return;
            }

            m_loginInFlight = false;
            LoginResult r = classifyFailure(res);
            // 服务端 401 明确说这枚 token 死了：把本地残留清掉，避免「界面已登录、
            // 请求全 401」的死循环（C# 时代踩过，见 AuthSession.Drop 的长注释）。
            if (res.errorCode == QLatin1String("TOKEN_INVALID")
                || res.errorCode == QLatin1String("ACCOUNT_GONE")
                || res.errorCode == QLatin1String("NO_TOKEN")) {
                invalidate(res.errorCode);
            }
            if (done) done(r);
        });
    });
}

// ── 结果解析 ─────────────────────────────────────────────────────────────────

LoginResult AuthSession::parseSuccessBody(const QByteArray& body, QJsonObject* dataOut)
{
    LoginResult r;
    r.outcome = LoginOutcome::Protocol;

    const QJsonDocument doc = QJsonDocument::fromJson(body);
    if (!doc.isObject()) {
        r.message = QString::fromUtf8("服务器返回格式异常");
        return r;
    }

    const QJsonObject root = doc.object();
    // 2xx 但 success=false：服务端理论上不会这么回，真遇到就按「业务拒绝」处理，
    // 有 message 就展示，没有就兜底。
    if (!root.value(QLatin1String("success")).toBool()) {
        r.outcome = LoginOutcome::Unknown;
        r.message = jsonStr(root, "message");
        if (r.message.isEmpty()) r.message = QString::fromUtf8("登录失败，请稍后重试");
        r.code = jsonStr(root, "code");
        return r;
    }

    const QJsonObject data = root.value(QLatin1String("data")).toObject();
    const QString token = jsonStr(data, "token");
    const QString user = jsonStr(data, "username");

    // token 或 username 缺一个就不能算登录成功：没有 token 后续请求全 401，
    // 没有 username 界面上连「你是谁」都显示不出来。
    if (token.isEmpty() || user.isEmpty()) {
        r.message = QString::fromUtf8("服务端返回数据不完整，请稍后重试");
        return r;
    }

    r.outcome = LoginOutcome::Ok;
    r.message = QString::fromUtf8("登录成功");
    r.username = user;
    r.role = jsonStr(data, "role");

    // token / signature / entitlement 走 dataOut 交给 applyLogin，不进 LoginResult：
    // LoginResult 会被传进 UI 层（登录框、埋点），越少携带敏感数据越好。
    if (dataOut) *dataOut = data;
    return r;
}

LoginResult AuthSession::classifyFailure(const net::ApiResult& res)
{
    LoginResult r;
    r.code = res.errorCode;

    // 服务端下发的 message 是中文且**可直接展示**（「用户名或密码错误」等），优先用它。
    // res.error 在 ApiClient 里已经优先取过 body.message，取不到才是 QNetworkReply 的
    // 英文错误串 —— 后者不适合直接给用户看，所以下面每种情况都有本地中文兜底。
    const QString serverMsg = res.error;

    const int status = res.httpStatus;

    // ── 传输层：连不上 / 超时 / DNS 失败。此时 httpStatus 通常是 0 ────────────
    if (status <= 0) {
        r.outcome = LoginOutcome::Network;
        // res.error 到这里已经是 ApiClient 翻好的中文（RemoteHostClosed →
        // 「连接被服务器或网络设备中断」等）。以前这里硬写一句固定文案，
        // 把「超时」和「连接被掐」混成同一句，用户和客服都无法据此判断。
        r.message = serverMsg.isEmpty()
                        ? QString::fromUtf8("无法连接服务器，请检查网络后重试")
                        : serverMsg;
        return r;
    }

    // ── 协议层：签名会话问题。**必须单独分类**，否则会被误报成「密码错误」。────
    // 这几个 code 说明请求根本没走到登录逻辑（服务端 sigGuard 拦的），
    // 用户做什么都没用 —— 要么升级客户端，要么等服务端恢复。
    if (r.code == QLatin1String("SIG_REQUIRED")
        || r.code == QLatin1String("SIG_SESSION_EXPIRED")
        || r.code == QLatin1String("SIG_EXPIRED")
        || r.code == QLatin1String("SIG_INVALID")
        || r.code == QLatin1String("SIG_REPLAY")) {
        r.outcome = LoginOutcome::Protocol;
        r.message = serverMsg.isEmpty()
                        ? QString::fromUtf8("客户端与服务器的通信协议不匹配，请升级到最新版本")
                        : serverMsg;
        return r;
    }

    // ── 403 业务拒绝：封禁 / 2FA ────────────────────────────────────────────
    if (status == 403) {
        // 403 的 body 里除了 code/message 还有业务字段（until/permanent/appeal、
        // ticket/maskedEmail），必须一起带出来 —— 否则界面只能显示一句「账号已被封禁」，
        // 用户不知道封到什么时候、能不能申诉。
        const QJsonDocument doc = QJsonDocument::fromJson(res.body);
        const QJsonObject root = doc.isObject() ? doc.object() : QJsonObject();
        const QJsonObject data = root.value(QLatin1String("data")).toObject();

        if (r.code == QLatin1String("BANNED")) {
            r.outcome = LoginOutcome::Banned;
            r.message = serverMsg.isEmpty() ? QString::fromUtf8("账号已被封禁，暂无法登录") : serverMsg;
            // until 是服务端原样下发的（"2026-11-09" / 完整 ISO 都有），不在这里格式化：
            // 格式化要猜格式，猜错就显示错日期，不如原样展示。
            r.bannedUntil = jsonStr(root, "until");
            r.permanent = root.value(QLatin1String("permanent")).toBool(false);
            // appeal 是对象 { status, reply } 或 null。只取 status 给 UI 用，
            // reply 是管理员回复正文，属于详情页的东西，这里不带。
            const QJsonValue appeal = root.value(QLatin1String("appeal"));
            if (appeal.isObject()) {
                r.appealStatus = jsonStr(appeal.toObject(), "status");
            }
            return r;
        }
        if (r.code == QLatin1String("2FA_REQUIRED")) {
            r.outcome = LoginOutcome::TwoFactor;
            r.message = serverMsg.isEmpty()
                            ? QString::fromUtf8("账号已开启登录双重验证，请输入验证码")
                            : serverMsg;
            r.twoFactorTicket = jsonStr(data, "ticket");
            r.maskedEmail = jsonStr(data, "maskedEmail");
            return r;
        }
        // 其它 403（无权限 / 风控）——按「服务端拒绝」处理，message 照展示。
        r.outcome = LoginOutcome::Unknown;
        r.message = serverMsg.isEmpty() ? QString::fromUtf8("服务器拒绝了这次登录") : serverMsg;
        return r;
    }

    // ── 401：凭据问题（服务端只在密码错时这么回）────────────────────────────
    if (status == 401) {
        r.outcome = LoginOutcome::BadCredentials;
        r.message = serverMsg.isEmpty() ? QString::fromUtf8("用户名或密码错误") : serverMsg;
        return r;
    }

    // ── 429：防撞库限流 ─────────────────────────────────────────────────────
    if (status == 429) {
        r.outcome = LoginOutcome::RateLimited;
        r.message = serverMsg.isEmpty()
                        ? QString::fromUtf8("登录尝试过于频繁，请稍后再试")
                        : serverMsg;
        return r;
    }

    // ── 5xx：服务端故障 ─────────────────────────────────────────────────────
    if (status >= 500) {
        r.outcome = LoginOutcome::ServerBusy;
        r.message = serverMsg.isEmpty() ? QString::fromUtf8("服务器繁忙，请稍后重试") : serverMsg;
        return r;
    }

    // ── 其它（400 参数错等）─────────────────────────────────────────────────
    r.outcome = LoginOutcome::Unknown;
    r.message = serverMsg.isEmpty()
                    ? QString::fromUtf8("登录失败（HTTP %1）").arg(status)
                    : serverMsg;
    return r;
}

// ── 应用结果 / 落盘 ──────────────────────────────────────────────────────────

void AuthSession::applyLogin(const LoginResult& result, const QJsonObject& data, bool remember)
{
    m_username = result.username;
    m_role = result.role;
    m_token = jsonStr(data, "token");
    m_signature = jsonStr(data, "signature");
    m_entitlement = data.value(QLatin1String("entitlement")).toObject();

    // expiresIn 是**秒**（服务端下发 86400）。缺失 / 非正数时按 24h 兜底 ——
    // 与服务端 signToken 的 expiresIn: '24h' 一致。用 UTC 毫秒存，跨时区不漂。
    qint64 expiresIn = 86400;
    const QJsonValue exp = data.value(QLatin1String("expiresIn"));
    if (exp.isDouble() && exp.toDouble() > 0) {
        expiresIn = static_cast<qint64>(exp.toDouble());
    }
    m_expiresAt = QDateTime::fromMSecsSinceEpoch(nowMs() + expiresIn * 1000, QTimeZone::UTC);

    if (remember) {
        saveToDisk();
    } else {
        // 不勾「记住登录状态」→ 磁盘上不留任何东西。必须**删**而不是「不写」：
        // 上次登录留下的 login.dat 会让下次启动自动登录，与这次的意图相反。
        removeAllFiles();
    }
}

bool AuthSession::saveToDisk() const
{
    // 没有 token 就别写（防止把「用户名有、token 空」的半截状态落盘，
    // 下次 restore 会读到一个永远登录不上的文件）。
    if (m_token.isEmpty()) return false;

    QJsonObject o;
    o.insert(QStringLiteral("username"), m_username);
    o.insert(QStringLiteral("token"), m_token);
    o.insert(QStringLiteral("role"), m_role);
    o.insert(QStringLiteral("signature"), m_signature);
    o.insert(QStringLiteral("entitlement"), m_entitlement);
    // 存毫秒时间戳而不是可读时间串：跨时区 / 夏令时都不会漂，也不用解析。
    o.insert(QStringLiteral("expiresAtMs"), static_cast<double>(m_expiresAt.isValid()
                                                                   ? m_expiresAt.toMSecsSinceEpoch()
                                                                   : 0));
    o.insert(QStringLiteral("savedAtMs"), static_cast<double>(nowMs()));

    // 🔴 恒写空串：老版本 C# 会把密码序列化进来，这里覆盖掉。
    //    保留这个字段（而不是直接不写）是为了让老文件被整份覆盖后密码确实没了。
    o.insert(QStringLiteral("password"), QString());

    const QByteArray payload = QJsonDocument(o).toJson(QJsonDocument::Compact);
    QByteArray content = QByteArray(kFileMagic) + obfuscate(payload);
    content.append('\n');

    const QString path = storagePath();
    QDir().mkpath(QFileInfo(path).absolutePath());

    // QSaveFile：写临时文件 + 原子 rename。中途崩溃 / 断电时旧文件还在，
    // 不会留下半截文件让下次启动读到损坏内容（然后被迫重新登录）。
    QSaveFile file(path);
    if (!file.open(QIODevice::WriteOnly | QIODevice::Truncate)) return false;
    if (file.write(content) != content.size()) {
        file.cancelWriting();
        return false;
    }
    return file.commit();
}

void AuthSession::removeAllFiles()
{
    // 🔴 三个位置都要删。restore() 按「新 → 旧 → 更早」找文件（与 C# 的
    //    FindExisting 同口径，为了老用户升级后能接着用），只删新路径的话，
    //    旧目录里的 login.dat 会被读回来 = 退出登录后凭据「复活」。
    const QStringList paths = {
        storagePath(),
        AppStatePaths::Legacy(QStringLiteral("login.dat")),
        AppStatePaths::Legacy2(QStringLiteral("login.dat")),
    };
    for (const QString& p : paths) {
        if (p.isEmpty()) continue;
        // 只删普通文件：路径被做成目录（恶作剧 / 异常安装）时 QFile::remove 会失败，
        // 失败就算了 —— 删不掉不该让退出登录报错。
        if (QFileInfo(p).isFile()) QFile::remove(p);
    }
}

QString AuthSession::readBackupFile(QString* username, QString* token, QString* role,
                                    QString* signature, QJsonObject* entitlement,
                                    QDateTime* expiresAt)
{
    // 迁移读取：新位置 → 旧缓存目录 → 更早的历史目录（老用户升级后登录态不丢）。
    const QStringList candidates = {
        storagePath(),
        AppStatePaths::Legacy(QStringLiteral("login.dat")),
        AppStatePaths::Legacy2(QStringLiteral("login.dat")),
    };

    for (const QString& path : candidates) {
        if (path.isEmpty() || !QFileInfo(path).isFile()) continue;

        QFile file(path);
        if (!file.open(QIODevice::ReadOnly)) continue;

        const QByteArray raw = file.readAll().trimmed();
        file.close();

        // 版本前缀不对 = 不是本格式（可能是 C# DPAPI 写的二进制 base64）。
        // 直接跳过，**不要**尝试猜 —— 猜错会把随机字节当 JSON 解析。
        if (!raw.startsWith(kFileMagic)) continue;

        const QByteArray json = deobfuscate(raw.mid(static_cast<int>(qstrlen(kFileMagic))));
        const QJsonDocument doc = QJsonDocument::fromJson(json);
        if (!doc.isObject()) continue;

        const QJsonObject o = doc.object();
        const QString t = jsonStr(o, "token");
        // 没有 token 的文件是废文件（saveToDisk 保证不会写出来，但老版本可能写过）。
        if (t.isEmpty()) continue;

        if (username) *username = jsonStr(o, "username");
        if (token) *token = t;
        if (role) *role = jsonStr(o, "role");
        if (signature) *signature = jsonStr(o, "signature");
        if (entitlement) *entitlement = o.value(QLatin1String("entitlement")).toObject();

        if (expiresAt) {
            const qint64 ms = static_cast<qint64>(
                o.value(QLatin1String("expiresAtMs")).toDouble());
            *expiresAt = ms > 0 ? QDateTime::fromMSecsSinceEpoch(ms, QTimeZone::UTC) : QDateTime();
        }
        return path;
    }
    return QString();
}

bool AuthSession::restore()
{
    // 已有内存态就不覆盖：登录成功后再调 restore() 不该把新 token 换回旧 token。
    if (!m_token.isEmpty()) return true;

    QString username, token, role, signature;
    QJsonObject entitlement;
    QDateTime expiresAt;

    const QString path = readBackupFile(&username, &token, &role, &signature, &entitlement,
                                        &expiresAt);
    if (path.isEmpty()) return false;

    m_username = username;
    m_token = token;
    m_role = role;
    m_signature = signature;
    m_entitlement = entitlement;
    m_expiresAt = expiresAt;

    // 从旧目录读到 → 顺手搬到新目录，避免下次又去读旧路径（旧目录会被退出清理删掉，
    // 不搬的话下次启动登录态就没了）。
    if (path != storagePath()) {
        saveToDisk();
        // 搬成功后把旧文件删掉，否则它会在下次 restore 时又被优先……不会（新路径已存在
        // 且排在前面），但留着是隐患：用户退出登录时两个都要删，不如现在清掉一个。
        if (QFileInfo(path).isFile()) QFile::remove(path);
    }

    return true;
}

void AuthSession::logout()
{
    // 服务端没有登出接口（token 是自包含 JWT，无法吊销），所以这是纯本地动作：
    // 清内存 + 删磁盘。已经发出去的 token 在到期前仍然有效 —— 这是 JWT 的固有性质，
    // 想立刻失效只能靠服务端的 session_epoch（那是管理员「强制下线」用的，不是登出）。
    m_username.clear();
    m_token.clear();
    m_role.clear();
    m_signature.clear();
    m_entitlement = QJsonObject();
    m_expiresAt = QDateTime();
    m_loginInFlight = false;
    // 让还在途中的登录回调作废：登出之后才回来的「登录成功」不该把状态又写回去
    // （否则用户点了退出，界面却过两秒自己变成已登录）。
    ++m_loginGeneration;

    removeAllFiles();
}

void AuthSession::invalidate(const QString& code)
{
    // 与 logout() 行为一致，只是入口语义不同（服务端说的 vs 用户点的）。
    // code 目前不用，但留着：将来若要按 code 决定「是否提示用户被强制下线」，
    // 就在这里分流，而不是让调用点各自判断。
    Q_UNUSED(code);
    logout();
}

} // namespace kc::auth
