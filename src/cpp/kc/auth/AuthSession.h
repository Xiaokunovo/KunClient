#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  AuthSession —— 登录态（token / 用户信息）的唯一持有者
//
//  为什么要有这一层：登录态在客户端至少有四个消费方 —— 设置页（显示当前账号 /
//  手动登录）、云端功能（每个请求要 Bearer 头）、以及服务端 401 的回调（必须把死
//  token 丢掉，否则界面显示已登录、请求却全 401）。
//  各存一份必然漂：有的地方能带出 token，有的地方带不出，症状是「一会儿能用一会儿
//  提示请重新登录」。所以集中在这里，别人只读它、只通过它改。
//
//  ── 两个口径，别混（对应 C# 的 AuthSession.IsAuthenticated / IsAuthenticatedAndFresh）──
//    · hasToken()   —— 只问「本地有没有 token」，**不看时间**，最宽松；
//    · isLoggedIn() —— 有 token **且**本地记录的到期时间还没到。
//  isLoggedIn() 是给「要不要弹登录框 / 界面显示已登录还是未登录」这类 UI 决策用的。
//  ⚠️ 两者都**不是授权依据**：授权永远在服务端，401 才是权威结论。本地时钟可能不准，
//     expiresAt 也只是签发时按服务端下发的 expiresIn 估出来的，与 JWT 真实有效期
//     未必逐秒一致。所以「本地说过期」只能用来**提前引导重新登录**，不能用来拒绝
//     一次本来会成功的操作（那种判断交给服务端的 401）。
//
//  ── 磁盘上存什么 ────────────────────────────────────────────────────────────
//  %LOCALAPPDATA%\KunClientState\login.dat（路径来自 kc::AppStatePaths，**不要**自己
//  拼 %LOCALAPPDATA%：旧缓存目录 KunClient 整个会在退出清理时被删掉，放那里等于每次
//  启动都要重新登录）。内容是用户名 / token / role / signature / entitlement / 到期
//  时间。**绝不存密码** —— 这是 2026-10-09 源码审计后的决定（见 C# LoginStorage 的长
//  注释）：密码一旦落盘，任何以该用户身份运行的程序都能还原出来，而刷机工具的威胁
//  模型恰恰是「本机还有别人的程序」。代价是登录框不再自动填密码，重新输一次即可。
//
//  🔴 关于 login.dat 的「加密」：**没有加密，只有混淆。**
//     kc/security/ 里只有 SHA-256/HMAC（摘要，不可逆）与 StrObf（编译期字面量混淆），
//     没有对称加密封装；项目红线又是不引第三方库。所以这里用「固定密钥 XOR + Base64」
//     把明文挡在「记事本直接看得见」之外 —— **它挡不住任何会写代码的人**。
//     真正的防护只有两条：%LOCALAPPDATA% 的目录 ACL（默认仅本用户可读），以及
//     「本来就不存密码」。
//     DPAPI 也评估过（crypt32 已经链着，零新增依赖）：CurrentUser 作用域对「同一用户
//     身份下的任何进程」是透明的，对上面那个威胁模型收益约等于 0，却多出一层
//     「换用户 / 漫游配置读不出来」的故障面，所以不用。**别把它当成加密。**
//
//  ── 线程 ────────────────────────────────────────────────────────────────────
//  内部持有一个 kc::net::ApiClient，而它是**非线程安全**的（QNetworkAccessManager
//  也绑定创建它的线程）。所以 login() 必须在 UI 线程调用；从别的线程调会自动排队
//  回 UI 线程执行（见 .cpp 里的线程闸门），不会静默写坏 socket。
//  其余 getter 只在 UI 线程读（与 SessionLog / FlashHistory 的口径一致）。
// ─────────────────────────────────────────────────────────────────────────────

#include <QDateTime>
#include <QJsonObject>
#include <QString>

#include <functional>
#include <memory>

namespace kc::net {
class ApiClient;
struct ApiResult;
}

namespace kc::auth {

/// 登录失败的原因分类。**必须分类**而不是只给一句话：401/403 是「服务端明确拒绝」
/// （改密码 / 申诉 / 升级客户端才有用），网络故障是「重试网络即可」，两者的处置完全
/// 不同；混成一个字符串就只能靠文案猜，而文案随时会改。
enum class LoginOutcome {
    Ok,              ///< 成功，token 已进内存（并按 remember 落盘）
    Invalid,         ///< 本地输入问题：用户名/密码为空、重复提交
    BadCredentials,  ///< 401：用户名或密码错误
    Banned,          ///< 403 + code=BANNED：账号被封（带到期时间 / 是否永久 / 申诉进展）
    TwoFactor,       ///< 403 + code=2FA_REQUIRED：需要第二因子（带 ticket 与打码邮箱）
    RateLimited,     ///< 429：登录尝试过于频繁
    ServerBusy,      ///< 5xx：服务端故障
    Protocol,        ///< 签名会话（SIG_*）或响应格式异常：客户端/服务端协议对不上
    Network,         ///< 连不上 / 超时 / 握不了手
    Unknown,         ///< 其它非 2xx，只有 message 可用
};

/// 一次登录的完整结果。UI 只需看 outcome + message；需要精细处理时再看其余字段。
struct LoginResult {
    LoginOutcome outcome = LoginOutcome::Invalid;

    /// 给人看的中文说明，**可直接展示**（服务端下发的 message 优先，缺省时用本地兜底文案）。
    QString message;
    /// 服务端 code 字段（BANNED / 2FA_REQUIRED / SIG_* / TOKEN_INVALID…），可能为空。
    QString code;

    // ── 成功时 ────────────────────────────────────────────────────────────
    QString username;
    QString role;

    // ── Banned 时 ─────────────────────────────────────────────────────────
    QString bannedUntil;      ///< 封禁到期时间（服务端原样下发，可能为空）
    bool permanent = false;   ///< 是否永久封禁
    QString appealStatus;     ///< 已提交申诉的状态（pending/approved/rejected），无申诉为空

    // ── TwoFactor 时 ──────────────────────────────────────────────────────
    QString twoFactorTicket;  ///< 交回 /api/v2/auth/2fa/verify 的票据
    QString maskedEmail;      ///< 验证码发往哪个打码邮箱（直接展示）

    bool ok() const { return outcome == LoginOutcome::Ok; }

    /// 服务端明确拒绝（401/403 业务语义）：与「网络不通」是两类问题。
    bool isAuthRejection() const
    {
        return outcome == LoginOutcome::BadCredentials || outcome == LoginOutcome::Banned
               || outcome == LoginOutcome::TwoFactor;
    }

    /// 传输层失败（连不上 / 超时 / 握手失败）：重试网络即可。
    bool isNetworkFailure() const { return outcome == LoginOutcome::Network; }
};

/// 登录回调。在 UI 线程执行；无论成败都**恰好调用一次**。
using LoginCallback = std::function<void(const LoginResult&)>;

/// 「发送验证码」回调。ok=false 时 message 是可直接展示的中文原因（60 秒频控 / 邮箱未注册等）。
using CodeCallback = std::function<void(bool ok, const QString& message)>;

class AuthSession
{
public:
    /// 全局单例。进程内唯一，首次调用时构造（因此第一次调用必须发生在 QApplication 之后）。
    static AuthSession& instance();

    AuthSession(const AuthSession&) = delete;
    AuthSession& operator=(const AuthSession&) = delete;
    ~AuthSession();

    // ── 登录 / 登出 ────────────────────────────────────────────────────────
    /// 密码登录（异步）。remember=false 时只在内存里留 token、**不落盘**，
    /// 并顺手清掉磁盘上已有的凭据（否则会出现「这次没勾记住、下次却自动登录」）。
    void login(const QString& username, const QString& password, LoginCallback done);
    void login(const QString& username, const QString& password, bool remember,
               LoginCallback done);

    // ── 其它登录方式（服务端接口 2026-11 起全部可用）────────────────────────
    /// 密钥（卡密）登录：POST /api/v2/auth/key-login。
    /// 服务端在密钥无效 / 已用 / 过期时统一回 401 KEY_INVALID（防枚举），
    /// 成功则自动建号或绑到已有账号，并可能叠加会员天数。
    void loginWithKey(const QString& key, bool remember, LoginCallback done);

    /// 邮箱验证码登录：POST /api/v2/auth/code-login。
    /// 验证码由 requestEmailCode(email, ...) 先行发送（type=login）。
    void loginWithEmailCode(const QString& email, const QString& code, bool remember,
                            LoginCallback done);

    /// 发送邮箱验证码：POST /api/v2/auth/send-code（本客户端只发 type=login）。
    /// 服务端有 60 秒 / 邮箱 + 10 条/小时/邮箱 + IP 级限流，失败原因直接回传展示。
    /// 🔴 只发码、不碰登录态；成功时不改 m_loginInFlight（与登录尝试互不干扰）。
    void requestEmailCode(const QString& email, CodeCallback done);

    /// 用户主动退出登录：清内存 + 删磁盘（新旧三个历史位置都删，见 .cpp）。
    /// 服务端没有登出接口（token 是自包含 JWT，无法吊销），所以是纯本地动作。
    void logout();

    /// 服务端判定这枚 token 已死（401 NO_TOKEN / TOKEN_INVALID / ACCOUNT_GONE，
    /// 或云端强制下线）时调用：清内存 + 删磁盘。
    /// 与 logout() 的区别只是**语义**（一个是用户点的、一个是服务端说的），
    /// 行为一致；分开命名是为了让调用点读起来就知道发生了什么。
    void invalidate(const QString& code = QString());

    /// 启动时从磁盘恢复登录态。成功（读到并解析出 token）返回 true。
    /// 已有内存态时直接返回 true，不覆盖 —— 重复调用是安全的。
    bool restore();

    // ── 状态 ───────────────────────────────────────────────────────────────
    /// 本地有没有 token（不看时间）。
    bool hasToken() const { return !m_token.isEmpty(); }

    /// 有 token 且本地记录的到期时间未到（到期时间未知时按「未过期」处理，交给服务端判）。
    bool isLoggedIn() const;

    QString currentToken() const { return m_token; }
    /// "Bearer <token>"，没有 token 时返回空串。给各处拼请求头用，避免有人漏掉 "Bearer "。
    QString authorizationHeader() const;

    // ── 用户信息 ───────────────────────────────────────────────────────────
    QString username() const { return m_username; }
    /// 原始角色 key（user / admin / developer），空串表示未知。
    QString role() const { return m_role; }
    /// 角色的中文名（普通用户 / 管理员 / 开发者），与服务端 ROLE_LABEL 同源。
    QString roleLabel() const;
    /// 个性签名（服务端下发，主窗口标题会用）。
    QString signature() const { return m_signature; }
    /// 服务端下发的 entitlement 原样对象（licensed / vipLevel / vipExpireAt / isStaff…）。
    /// 保留整个对象而不是拆成若干字段：服务端加字段时这里不用跟着改。
    QJsonObject entitlement() const { return m_entitlement; }

    /// 订阅服务刷新权益后回写（SubscriptionService::applyEntitlement 调用）。
    /// persist=true 时顺带重写 login.dat —— 这样下次启动 restore() 拿到的
    /// entitlement 就是最后一次 /subscription/me 的结论，而不是登录那一刻的旧快照。
    /// 🔴 只改权益对象，不碰 token / 用户信息 / 到期时间，也不改登录代次与落盘格式。
    void updateEntitlement(const QJsonObject& entitlement, bool persist);

    QString vipLevel() const;
    QString vipLevelLabel() const;
    QString vipExpireAt() const;
    /// 服务端判定的「能不能用」；字段缺失时按 true（服务端没给结论就别拦人）。
    bool licensed() const;
    /// licensed=false 时的原因（中文，可直接展示）。
    QString entitlementReason() const;

    /// token 到期时间（本地估算）。无效 QDateTime 表示未知。
    QDateTime expiresAt() const { return m_expiresAt; }

    // ── 路径 / 测试 ────────────────────────────────────────────────────────
    /// login.dat 的落盘路径（%LOCALAPPDATA%\KunClientState\login.dat）。
    static QString storagePath();

    /// 仅单测：把落盘目录指到临时目录，避免测试写进真实用户状态目录。
    /// 传空串恢复默认。
    static void setDirForTest(const QString& dir);

private:
    AuthSession();

    /// 真正发一次「握手 + 签名 POST」的登录请求（密码 / 密钥 / 邮箱验证码共用）。
    ///
    /// @param path  登录端点（/api/v2/login、/api/v2/auth/key-login、/api/v2/auth/code-login）
    /// @param body  完整请求体（已含凭据；重试时原样重发）
    /// @param gen   本次登录的「代」号。回调回来时若 m_loginGeneration 已经变了
    ///              （用户超时后重试、或已 logout/invalidate），说明这次的结果属于
    ///              一次已被放弃的尝试：**必须整份丢弃**，不能写内存态、不能回调 UI。
    ///              旧实现没有这个检查，慢请求晚到会覆盖新登录 —— 症状是「登录成功
    ///              但进主界面显示的是上一个账号」，极难排查。
    /// @param retried 已经重试过一次了吗。两处重试都只看它，保证最多只重试一轮：
    ///              · SIG_SESSION_EXPIRED / SIG_REQUIRED / SIG_EXPIRED → 重新握手再发；
    ///              · 传输层瞬时失败（对端关连接 / 超时，即用户看到的 "Connection closed"）
    ///                → 原样再发一次。
    ///              🔴 不能无限重：握手限流是 30 次/小时/IP，登录限流是 20 次/10 分钟/IP，
    ///                循环重试会把正常用户自己挡在门外（429）。
    void sendAuthRequest(const QString& path, const QJsonObject& body, bool remember,
                         LoginCallback done, quint64 gen, bool retried = false);

    /// 把失败响应翻译成分类结果（401/403/429/5xx/网络/协议），并把 BANNED / 2FA 的
    /// 附加字段（until / permanent / appeal / ticket / maskedEmail）填进结果。
    static LoginResult classifyFailure(const net::ApiResult& res);

    /// 解析成功响应。data 不完整时返回 outcome=Protocol 的结果。
    /// dataOut 非空时把服务端的 data 对象原样带出来（token / signature / entitlement
    /// 都在里面，由 applyLogin 消费 —— 它们不进 LoginResult，避免敏感字段被传进 UI 层）。
    static LoginResult parseSuccessBody(const QByteArray& body, QJsonObject* dataOut);

    /// 把成功结果写进内存；remember 为真时落盘。data 是服务端下发的 data 对象。
    void applyLogin(const LoginResult& result, const QJsonObject& data, bool remember);

    /// 落盘（QSaveFile 原子替换）。失败静默 —— 存不下登录态不该让登录本身失败。
    bool saveToDisk() const;
    /// 删掉所有历史位置的 login.dat（退出登录用，防止旧文件把凭据「复活」）。
    static void removeAllFiles();
    /// 读盘：返回第一个存在且**能读出 token** 的文件路径；读不出来返回空。
    static QString readBackupFile(QString* username, QString* token, QString* role,
                                  QString* signature, QJsonObject* entitlement,
                                  QDateTime* expiresAt);

    std::unique_ptr<net::ApiClient> m_api;

    QString m_username;
    QString m_token;
    QString m_role;
    QString m_signature;
    QJsonObject m_entitlement;
    QDateTime m_expiresAt;

    bool m_loginInFlight = false;   ///< 防重复提交（登录按钮 + 回车可能连点两下）
    qint64 m_loginStartedMs = 0;    ///< 本次登录的发起时刻，用于给 m_loginInFlight 兜底超时

    /// 登录「代」号：每次真正发起登录 / 主动登出时 +1。
    /// 慢请求的回调靠比对它判断自己是否已经过气（见 sendAuthRequest 的注释）。
    quint64 m_loginGeneration = 0;

    static QString s_dirOverride;   ///< 仅测试用
};

} // namespace kc::auth
