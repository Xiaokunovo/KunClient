#include "kc/diag/LogUploadService.h"

#include "kc/auth/AuthSession.h"
#include "kc/diag/LogCollector.h"
#include "kc/net/ApiClient.h"
#include "kc/version.h"

#include <QDateTime>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonValue>
#include <QPointer>
#include <QStringList>
#include <QSysInfo>

#include <utility>

namespace kc::diag {
namespace {

constexpr int kMaxBuildLength = 40;   // 服务端 String(body.build).slice(0, 40)

/// 只保留尾部 keep 字节，并把起点挪到一个**行首** —— 日志按行读，
/// 从半行开始会让开发者看到一条被劈开的记录，误以为是工具写坏了。
QByteArray tailBytes(const QByteArray& content, qint64 keep)
{
    if (keep <= 0) return QByteArray();
    if (content.size() <= keep) return content;

    const qint64 start = content.size() - keep;
    // 在尾部这一段里找第一个换行，从它**后面**开始 —— 少保留几十字节，
    // 换来「每条记录都是完整的」。
    const qint64 nl = content.indexOf('\n', static_cast<int>(start));
    const qint64 from = (nl >= 0 && nl + 1 < content.size()) ? nl + 1 : start;
    return content.mid(static_cast<int>(from));
}

/// 解析服务端错误体里的 code / message。
void readErrorBody(const QByteArray& body, QString* code, QString* message)
{
    if (body.isEmpty()) return;
    const QJsonDocument doc = QJsonDocument::fromJson(body);
    if (!doc.isObject()) return;
    const QJsonObject o = doc.object();
    if (code && code->isEmpty()) *code = o.value(QStringLiteral("code")).toString();
    if (message && message->isEmpty()) {
        *message = o.value(QStringLiteral("message")).toString();
    }
}

} // namespace

// ─────────────────────────────────────────────────────────────────────────────
//  纯逻辑层
// ─────────────────────────────────────────────────────────────────────────────

bool LogUploadService::isValidFileName(const QString& name)
{
    if (name.isEmpty() || name.size() > 64) return false;
    // 服务端正则 ^[\w.-]{1,64}$，JS 的 \w = [A-Za-z0-9_]（**不含** Unicode 字母）。
    // 这里逐字符判，不用 QRegularExpression —— 一次上传最多 5 个名字，
    // 省掉一个正则编译；也免得有人把 \w 的 Unicode 语义搞混。
    for (const QChar c : name) {
        const ushort u = c.unicode();
        const bool ok = (u >= 'a' && u <= 'z') || (u >= 'A' && u <= 'Z')
                        || (u >= '0' && u <= '9') || u == '_' || u == '.' || u == '-';
        if (!ok) return false;
    }
    // 服务端不额外拦 ".."，但落盘用的是 client-log-<id>.json、原文件名只进 JSON 内容，
    // 所以这里不必再防路径穿越；加一条只为让「明显不像日志名」的东西早点掉。
    return name != QLatin1String(".") && name != QLatin1String("..");
}

LogUploadPlan planLogUpload(const QVector<LogUploadFile>& raw)
{
    LogUploadPlan plan;
    if (raw.isEmpty()) return plan;

    // ── ① 过滤：文件名不合法 / 空内容 ────────────────────────────────────
    // 服务端对**任何一个**不合规文件名是 400 掉整包（不是跳过该文件），
    // 所以本地必须先剔掉，宁缺勿滥。
    QVector<LogUploadFile> kept;
    kept.reserve(raw.size());
    for (const LogUploadFile& item : raw) {
        if (!LogUploadService::isValidFileName(item.name)) continue;
        if (item.content.isEmpty()) continue;   // 服务端 `if (!buf.length) continue` 同口径
        LogUploadFile f = item;
        f.originalBytes = item.content.size();
        f.bytes = item.content.size();
        kept.push_back(f);
    }
    if (kept.isEmpty()) return plan;

    // ── ② 单文件裁剪：超 1MB 只留尾部 ────────────────────────────────────
    // 服务端对超 1MB 是 400 硬失败，所以这一步是「能不能传上去」的前提，
    // 不是优化。日志价值在最近的部分，所以留尾部。
    for (LogUploadFile& f : kept) {
        if (f.content.size() <= kLogUploadMaxFileBytes) continue;
        f.content = tailBytes(f.content, kLogUploadMaxFileBytes);
        f.bytes = f.content.size();
        ++plan.trimmedCount;
    }

    // ── ③ 文件数：超 5 个丢最旧的 ────────────────────────────────────────
    // 输入按「旧 → 新」排（LogCollector 的契约），所以从头丢。
    if (kept.size() > kLogUploadMaxFiles) {
        const int drop = kept.size() - kLogUploadMaxFiles;
        kept.remove(0, drop);
    }

    // ── ④ 合计：超 2MB 从最旧的开始丢 ────────────────────────────────────
    // 注意这里丢的是**整个文件**而不是继续裁字节：把一份日志裁成几 KB 的碎片，
    // 对定位问题几乎没有价值，还不如完整地保留最近的那一两份。
    qint64 total = 0;
    for (const LogUploadFile& f : std::as_const(kept)) total += f.bytes;
    while (total > kLogUploadMaxTotalBytes && kept.size() > 1) {
        total -= kept.front().bytes;
        kept.remove(0, 1);
    }

    // ── ⑤ 兜底：单文件本身就超合计上限（理论上不会，因为已裁到 1MB）──────
    // 万一常量将来被改成「单文件上限 > 合计上限」，这里保证发出去的东西仍然合规。
    if (kept.size() == 1 && kept.front().bytes > kLogUploadMaxTotalBytes) {
        LogUploadFile& f = kept.front();
        f.content = tailBytes(f.content, kLogUploadMaxTotalBytes);
        f.bytes = f.content.size();
        ++plan.trimmedCount;
        total = f.bytes;
    }

    plan.files = kept;
    plan.totalBytes = total;

    // ── ⑥ 给用户一句人话 ─────────────────────────────────────────────────
    // 不提示的话，用户会以为传了全量日志，开发者看到的是残缺的，两边都冤。
    QStringList notes;
    if (plan.trimmedCount > 0) {
        notes << QStringLiteral("有 %1 个日志文件过大，只上传了最近的部分")
                     .arg(plan.trimmedCount);
    }
    if (raw.size() > plan.files.size() && plan.trimmedCount == 0) {
        notes << QStringLiteral("日志较多，已只上传最近 %1 个文件").arg(plan.files.size());
    }
    plan.warning = notes.join(QStringLiteral("；"));
    return plan;
}

LogUploadPlan collectAndPlan(const QString& dir)
{
    // 采集口径复用 LogCollector（与「导出诊断包」同一个来源、同一套保新丢旧），
    // 这里只做**服务端限制**下的二次裁剪 —— 两层的上限不一样：
    //   LogCollector 默认 5 个 / 2MB（诊断包口径）；
    //   服务端要求 5 个 / 单 1MB / 合 2MB（多一道单文件上限）。
    const QVector<LogFileItem> items =
        collectRecentLogs(dir, kLogUploadMaxFiles, kLogUploadMaxTotalBytes);

    QVector<LogUploadFile> raw;
    raw.reserve(items.size());
    for (const LogFileItem& item : items) {
        LogUploadFile f;
        f.name = item.name;
        f.content = item.content;
        f.bytes = item.content.size();
        f.originalBytes = item.content.size();
        raw.push_back(f);
    }
    return planLogUpload(raw);
}

QJsonObject buildLogUploadPayload(const QVector<LogUploadFile>& files, const QString& build,
                                  const QString& note, const QJsonObject& meta)
{
    QJsonObject root;
    root.insert(QStringLiteral("build"), build.left(kMaxBuildLength));
    root.insert(QStringLiteral("note"), note.left(kLogUploadMaxNoteLength));
    if (!meta.isEmpty()) root.insert(QStringLiteral("meta"), meta);

    QJsonArray arr;
    for (const LogUploadFile& f : files) {
        QJsonObject fo;
        fo.insert(QStringLiteral("name"), f.name);
        fo.insert(QStringLiteral("size"), f.bytes);
        // 🔴 唯一一处 base64 编码点。裁剪已经在**字节层**做完（planLogUpload），
        //    绝不能在 base64 串上截断 —— 那样解出来是乱码且服务端不报错。
        fo.insert(QStringLiteral("content"), QString::fromLatin1(f.content.toBase64()));
        arr.append(fo);
    }
    root.insert(QStringLiteral("files"), arr);
    return root;
}

// ─────────────────────────────────────────────────────────────────────────────
//  编排层
// ─────────────────────────────────────────────────────────────────────────────

LogUploadService::LogUploadService(kc::net::ApiClient* api, QObject* parent)
    : QObject(parent), m_api(api)
{
}

LogUploadService::~LogUploadService() = default;

LogUploadResult LogUploadService::classifyFailure(int httpStatus, const QString& code,
                                                  const QString& serverMessage,
                                                  const QString& transportError)
{
    LogUploadResult r;
    r.httpStatus = httpStatus;
    r.code = code;
    // 服务端下发的 message 一律优先：它是运维/开发者改过措辞的那一份，
    // 本地兜底文案只在拿不到 message 时用（与 AuthSession::classifyFailure 同口径）。
    const QString server = serverMessage.trimmed();

    switch (httpStatus) {
    case 401:
        // 401 三种 code 的处置**不同**：NO_TOKEN / TOKEN_INVALID 要重新登录；
        // SIG_* 是签名会话过期，客户端自己重新握手就能继续（用户无感）。
        r.outcome = LogUploadOutcome::Protocol;
        if (code == QLatin1String("NO_TOKEN") || code == QLatin1String("TOKEN_INVALID")
            || code == QLatin1String("ACCOUNT_GONE") || code == QLatin1String("KICKED")) {
            r.outcome = LogUploadOutcome::NotLoggedIn;
        } else if (code.startsWith(QLatin1String("SIG_"))) {
            r.outcome = LogUploadOutcome::Protocol;
        } else {
            // 没有 code 的 401：服务端 authMiddleware 每条 401 都带 code，
            // 走到这里多半是代理/网关塞的，按「登录态有问题」处理更符合用户预期。
            r.outcome = LogUploadOutcome::NotLoggedIn;
        }
        break;

    case 403:
        r.outcome = (code == QLatin1String("BANNED")) ? LogUploadOutcome::Banned
                                                      : LogUploadOutcome::NotLoggedIn;
        break;

    case 429:
        r.outcome = LogUploadOutcome::RateLimited;
        break;

    case 400:
        // 服务端 400 只有三类：没有文件 / 超过 5 个 / 文件名不合法 / 单文件超 1MB /
        // 合计超 2MB。本地已经裁过，真走到这里是**客户端与服务端口径漂了**。
        r.outcome = LogUploadOutcome::TooLarge;
        break;

    case 0:
        // 没有 HTTP 状态码 = 传输层就失败了（连不上 / DNS / 超时 / TLS）。
        r.outcome = LogUploadOutcome::Network;
        break;

    default:
        if (httpStatus >= 500) r.outcome = LogUploadOutcome::ServerBusy;
        else if (httpStatus >= 200 && httpStatus < 300) r.outcome = LogUploadOutcome::Protocol;
        else r.outcome = LogUploadOutcome::Unknown;
        break;
    }

    if (!server.isEmpty()) {
        r.message = server;
        return r;
    }

    switch (r.outcome) {
    case LogUploadOutcome::NotLoggedIn:
        r.message = QStringLiteral("登录已过期，请重新登录后再上传");
        break;
    case LogUploadOutcome::Banned:
        r.message = QStringLiteral("账号当前处于封禁状态，无法上传日志");
        break;
    case LogUploadOutcome::RateLimited:
        r.message = QStringLiteral("上传太频繁了，请稍后再试（同一账号每小时最多 5 份）");
        break;
    case LogUploadOutcome::TooLarge:
        r.message = QStringLiteral("日志体积超出服务器限制，请稍后重试或改用「导出诊断包」");
        break;
    case LogUploadOutcome::ServerBusy:
        r.message = QStringLiteral("服务器暂时不可用，请稍后再试");
        break;
    case LogUploadOutcome::Protocol:
        if (code.startsWith(QLatin1String("SIG_"))) {
            r.message = QStringLiteral("客户端与服务器通信校验失败，请重启客户端后再试");
        } else {
            r.message = QStringLiteral("服务器返回了无法识别的内容");
        }
        break;
    case LogUploadOutcome::Network:
        r.message = transportError.trimmed().isEmpty()
                        ? QStringLiteral("无法连接服务器，请检查网络")
                        : QStringLiteral("无法连接服务器：%1").arg(transportError.trimmed());
        break;
    default:
        r.message = transportError.trimmed().isEmpty()
                        ? QStringLiteral("上传失败，请稍后再试")
                        : transportError.trimmed();
        break;
    }
    return r;
}

void LogUploadService::upload(const LogUploadPlan& plan, const QString& note,
                              LogUploadCallback done)
{
    // 防重复：按钮 + 回车可能连点两下。第二个回调也要给，否则 UI 会一直转圈。
    if (m_busy) {
        LogUploadResult r;
        r.outcome = LogUploadOutcome::Unknown;
        r.message = QStringLiteral("正在上传中，请稍候");
        if (done) done(r);
        return;
    }

    if (!m_api) {
        LogUploadResult r;
        r.outcome = LogUploadOutcome::Protocol;
        r.message = QStringLiteral("内部错误：上传服务未初始化");
        if (done) done(r);
        return;
    }

    if (plan.files.isEmpty()) {
        LogUploadResult r;
        r.outcome = LogUploadOutcome::NoLogs;
        r.message = QStringLiteral("本机还没有可上传的日志");
        if (done) done(r);
        return;
    }

    // 🔴 本地没有 token 就别白跑一趟网络：服务端一定回 401 NO_TOKEN，
    //    而那要一次握手 + 一次往返。直接给「请重新登录」，快且准。
    const QString auth = kc::auth::AuthSession::instance().authorizationHeader();
    if (auth.isEmpty()) {
        LogUploadResult r;
        r.outcome = LogUploadOutcome::NotLoggedIn;
        r.message = QStringLiteral("请先登录后再上传日志");
        if (done) done(r);
        return;
    }
    m_api->setAuthToken(auth);

    m_busy = true;
    postNow(plan, note, std::move(done), /*retried=*/false);
}

void LogUploadService::postNow(const LogUploadPlan& plan, const QString& note,
                               LogUploadCallback done, bool retried)
{
    // 先握手再 POST（与 ApiClient 头文件的口径一致）。
    // QPointer 守卫：服务可能在握手返回前被销毁（对话框关掉 → parent 一起没了）。
    QPointer<LogUploadService> guard(this);

    auto doPost = [guard, plan, note, done, retried]() mutable {
        if (guard.isNull()) return;

        // 🔴 每次真正发请求前**重取** token，而不是沿用 upload() 那一刻的快照。
        //    上传途中用户可能被强制下线 / 重新登录（重试路径尤其如此：401 之后
        //    对话框正是引导用户去重新登录）。沿用旧串会把「刚登录成功却仍报未登录」
        //    这种诡异现象带给用户，而真正原因只是我们手里握着的是过期的那一份。
        //    空串 = 登录态已被清掉，立刻按未登录收尾，不再白跑一趟网络。
        const QString auth = kc::auth::AuthSession::instance().authorizationHeader();
        if (auth.isEmpty()) {
            guard->m_busy = false;
            LogUploadResult r;
            r.outcome = LogUploadOutcome::NotLoggedIn;
            r.message = QStringLiteral("登录已过期，请重新登录后再上传");
            if (done) done(r);
            return;
        }
        guard->m_api->setAuthToken(auth);

        const QJsonObject payload = buildLogUploadPayload(
            plan.files, QString::fromLatin1(kc::kVersionString), note,
            [] {
                // meta：与客户端同意弹窗里逐条列明的内容对应（版本 / 系统环境 / 账号名）。
                // 服务端只把它原样存进 JSON，不解析，所以字段集合可以自由扩展。
                QJsonObject m;
                m.insert(QStringLiteral("clientVersion"),
                         QString::fromLatin1(kc::kVersionString));
                m.insert(QStringLiteral("engineVersion"),
                         QString::fromLatin1(kc::kEdlEngineVersion));
                m.insert(QStringLiteral("kernel"), QSysInfo::kernelType());
                m.insert(QStringLiteral("arch"), QSysInfo::currentCpuArchitecture());
                m.insert(QStringLiteral("buildAbi"), QSysInfo::buildAbi());
                m.insert(QStringLiteral("username"),
                         kc::auth::AuthSession::instance().username());
                m.insert(QStringLiteral("uploadedAt"),
                         QDateTime::currentDateTime().toString(Qt::ISODate));
                return m;
            }());

        const QByteArray body = QJsonDocument(payload).toJson(QJsonDocument::Compact);
        const qint64 bodyBytes = body.size();
        const int fileCount = static_cast<int>(plan.files.size());

        QPointer<LogUploadService> inner(guard);
        guard->m_api->post(
            QStringLiteral("/api/v2/client/logs"), body,
            [inner, done, bodyBytes, fileCount, retried, plan, note](
                const kc::net::ApiResult& res) mutable {
                if (inner.isNull()) return;
                inner->m_busy = false;

                // ── 成功路径 ────────────────────────────────────────────
                if (res.ok) {
                    const QJsonDocument doc = QJsonDocument::fromJson(res.body);
                    const QJsonObject root = doc.isObject() ? doc.object() : QJsonObject();
                    // 服务端 success 恒为 true；这里仍校验一次 —— 2xx 但 success=false
                    // 只可能出现在网关改写，不能当成功处理。
                    if (!root.value(QStringLiteral("success")).toBool()) {
                        LogUploadResult r;
                        r.outcome = LogUploadOutcome::Protocol;
                        r.httpStatus = res.httpStatus;
                        r.message = QStringLiteral("服务器返回了无法识别的内容");
                        if (done) done(r);
                        return;
                    }
                    LogUploadResult r;
                    r.outcome = LogUploadOutcome::Ok;
                    r.httpStatus = res.httpStatus;
                    r.uploadedBytes = bodyBytes;
                    r.fileCount = fileCount;
                    const QString msg = root.value(QStringLiteral("message")).toString();
                    r.message = msg.isEmpty() ? QStringLiteral("日志已上传，谢谢！") : msg;
                    if (done) done(r);
                    return;
                }

                // ── 签名会话过期：重新握手再试**一次** ──────────────────
                // 与 CloudDriverPage 同口径。只重试一次：服务端刚发的会话不会立刻过期，
                // 连续两次失败说明是别的问题（时钟偏差 / 密钥不对），再重试只是白烧额度。
                const bool sigProblem =
                    res.errorCode == QLatin1String("SIG_SESSION_EXPIRED")
                    || res.errorCode == QLatin1String("SIG_REQUIRED")
                    || res.errorCode == QLatin1String("SIG_INVALID")
                    || res.errorCode == QLatin1String("SIG_EXPIRED");
                if (sigProblem && !retried) {
                    // 重新握手后**保持 busy**，接着再发一次。
                    inner->m_busy = true;
                    inner->postNow(plan, note, done, /*retried=*/true);
                    return;
                }

                // ── 其它失败：分类 ──────────────────────────────────────
                QString code = res.errorCode;
                QString message;
                readErrorBody(res.body, &code, &message);
                LogUploadResult r = classifyFailure(res.httpStatus, code, message, res.error);
                r.uploadedBytes = bodyBytes;
                r.fileCount = fileCount;
                if (done) done(r);
            });
    };

    // 🔴 首次尝试已握手就直接发；但**重试**时必须强制重新握手。
    //
    //    原因：ApiClient::signedIn() 只回答「内存里有没有 sid/secret」，它**看不出
    //    这对已经过期**——服务端回 SIG_SESSION_EXPIRED 时，本地两个字段还好端端待着。
    //    所以「重试」如果仍走 signedIn() 分支，就是把同一份过期会话原样再送一遍，
    //    必然再吃一次同样的 401，而 retried 已经为 true、不会再重试 —— 这条重试
    //    路径等于完全白写，用户看到的是「上传失败」而不是自愈。
    //    重试走 handshake 分支，ApiClient 会用新 sid/secret 覆盖旧的。
    //
    // 🔴 重试时必须传 force=true（见下面的调用）。ApiClient::handshake() 默认会
    //    复用「本地认为还新鲜」的会话直接返回成功、**根本不发网络请求**（那是防
    //    握手限流 30 次/小时/IP 的短路）。而 SIG_SESSION_EXPIRED 这种错位恰恰是
    //    「本地看着新鲜、服务端已经清掉」（服务端重启会清空 sigSessions，我们本地
    //    记的到期时间却还在 24 小时之后）。不强制重握，就拿到同一个已死的会话，
    //    再发一次同样的请求、再吃一次同样的 401 —— 重试路径等于白写。
    if (m_api->signedIn() && !retried) {
        doPost();
        return;
    }

    m_api->handshake(
        [guard, doPost, done](bool ok, const QString& handshakeError) mutable {
            if (guard.isNull()) return;
            if (!ok) {
                // 握手失败就别发 POST 了：服务端一定回 SIG_REQUIRED，
                // 那个错误码会掩盖真正的「连不上服务器」。
                guard->m_busy = false;
                LogUploadResult r;
                r.outcome = LogUploadOutcome::Network;
                r.message = handshakeError.trimmed().isEmpty()
                                ? QStringLiteral("无法连接服务器，请检查网络")
                                : QStringLiteral("无法连接服务器：%1")
                                      .arg(handshakeError.trimmed());
                if (done) done(r);
                return;
            }
            doPost();
        },
        /*force=*/true);
}

} // namespace kc::diag
