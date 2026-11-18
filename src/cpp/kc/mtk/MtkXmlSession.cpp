#include "kc/mtk/MtkXmlSession.h"

#include "kc/mtk/MtkTransport.h"

#include <QDeadlineTimer>
#include <QtEndian>   // qFromLittleEndian：MTK 分区头是小端

namespace kc::mtk {
namespace {

/// `<field` 之后的第一个字符必须是这些之一，这个标签才算"名字就是 field"。
/// 否则 `<size_x>` 会被误认成 `<size>` —— 于是"取 size 拿到了 size_x 的值"，
/// 这种错误在真机上表现为"分区大小莫名其妙"，极难定位。
bool isTagNameEnd(QChar ch)
{
    return ch == QLatin1Char('>') || ch == QLatin1Char('/') || ch == QLatin1Char(' ')
           || ch == QLatin1Char('\t') || ch == QLatin1Char('\r') || ch == QLatin1Char('\n');
}

/// 把可能很长的应答截断成一行，供错误文案使用（日志里塞整帧会把 UI 刷爆）。
QString brief(const QString& text, int maxChars = 96)
{
    QString oneLine = text;
    oneLine.replace(QLatin1Char('\n'), QLatin1Char(' '));
    oneLine.replace(QLatin1Char('\r'), QLatin1Char(' '));
    oneLine = oneLine.trimmed();
    if (oneLine.size() <= maxChars) return oneLine;
    return oneLine.left(maxChars) + QStringLiteral("…");
}

/// 从裸键值文本（`…result=OK…`）里取值。
///   键名必须**整词**匹配（`myresult=` 不算命中）；
///   值取到空白 / `<` / `;` / `,` 为止（这些是公开文本应答里仅有的分隔符）。
/// 🔴 只支持 `key=value`；`key="value"` / `key:value` 未获资料确认，不认。
///
/// 🔴 全程用 indexOf(..., Qt::CaseInsensitive) 而不是先 QString::toLower() 再找：
///    toLower() **不保证长度不变**（个别字符会展开成多码点），一旦长度变了，
///    拿小写串里的下标去原串里 mid() 就会切错位置。
QString plainKeyValue(const QString& text, const QString& key)
{
    const QString want = key + QLatin1Char('=');
    int from = 0;
    while (true) {
        const int at = text.indexOf(want, from, Qt::CaseInsensitive);
        if (at < 0) return QString();
        const bool boundary = at == 0
                              || !(text.at(at - 1).isLetterOrNumber()
                                   || text.at(at - 1) == QLatin1Char('_'));
        if (!boundary) {
            from = at + 1;
            continue;
        }
        const int valueStart = at + want.size();
        int end = valueStart;
        while (end < text.size()) {
            const QChar ch = text.at(end);
            if (ch.isSpace() || ch == QLatin1Char('<') || ch == QLatin1Char(';')
                || ch == QLatin1Char(',')) {
                break;
            }
            ++end;
        }
        return text.mid(valueStart, end - valueStart).trimmed();
    }
}

} // namespace

XmlSession::XmlSession(ITransport* transport, QObject* parent)
    : QObject(parent)
    , m_tp(transport)
{
}

void XmlSession::setTimeoutMs(int ms)
{
    m_timeoutMs = ms > 0 ? ms : kXmlFrameTimeoutMs;
}

int XmlSession::maxWritePacket() const
{
    return m_tp ? m_tp->maxWritePacket() : 0;
}

// ── 帧原语 ──────────────────────────────────────────────────────────────────
//
// 🔴 2026-11-05 重大修正：XML DA **不是纯文本流**。
//    之前按「命令 + NUL / 应答 + NUL」实现，是错的。真实线格式（已对照公开实现核对）：
//
//      ┌──────────── 12 字节包头 ────────────┐┌──── payload ────┐
//      │ magic 0xFEEEEEEF │ datatype │ length ││ length 个字节    │
//      └────────────── <III 小端 ───────────┘└─────────────────┘
//
//    **与 XFlash 用的是同一套包头**（DataType::ProtocolFlow / Message）。差别只在
//    payload 的内容：XFlash 放二进制命令字，XML DA 放 XML 文本 + 结尾 NUL。
//    也就是说「XML DA 是另一个协议栈」这个说法只对高层命令而言，传输层是共用的。
//
//    因此下面的读写都必须按「先读 12 字节包头 → 按 length 精确读完 payload」来做，
//    而不是逐字节找 NUL —— 后者会在第一个 NUL 就截断（XML 里本来就有 NUL 的情况
//    虽然少，但包头里的 0x00 字节是**必然**存在的：0xFEEEEEEF 小端后跟 datatype=1
//    就是 EF EE EE FE 01 00 00 00 …）。
//
//    Message 型包（datatype=2）是 DA 的日志/串口输出，要跳过并记录，不能当应答。

bool XmlSession::readFrame(QByteArray* out, QString* error, bool rawData)
{
    if (out) out->clear();
    if (error) error->clear();

    // 最多跳过这么多个 Message 包：DA 吐日志可以很长，但必须有上限，
    // 否则一个疯狂打日志的 DA 能让这里永远转下去。
    constexpr int kMaxSkippedMessages = 256;

    for (int skipped = 0; skipped <= kMaxSkippedMessages; ++skipped) {
        if (cancelled()) {
            if (error) *error = QStringLiteral("已取消（应答帧未读完）");
            return false;
        }

        // ① 12 字节包头。整帧计时从这里开始。
        const QByteArray header = m_tp->readExact(kXmlPacketHeaderLen, m_timeoutMs);
        if (header.size() != kXmlPacketHeaderLen) {
            if (error) {
                *error = QStringLiteral("等待应答包头超时（%1 ms，收到 %2/%3 字节）")
                             .arg(m_timeoutMs)
                             .arg(header.size())
                             .arg(kXmlPacketHeaderLen);
            }
            return false;
        }

        const quint32 magic = qFromLittleEndian<quint32>(header.constData());
        if (magic != kXmlPacketMagic) {
            // 包头都不对 = 帧边界已经不可信。这是**不可恢复**的错位：
            // 后面每一条命令都会读到垃圾。必须废掉会话。
            m_usable = false;
            if (error) {
                *error = QStringLiteral("应答包头 magic 不对（0x%1，期望 0x%2）—— 帧边界已失步")
                             .arg(magic, 8, 16, QLatin1Char('0'))
                             .arg(kXmlPacketMagic, 8, 16, QLatin1Char('0'));
            }
            return false;
        }

        const quint32 datatype = qFromLittleEndian<quint32>(header.constData() + 4);
        quint32 length = qFromLittleEndian<quint32>(header.constData() + 8);

        // ② Message 包（DA 日志）：多 4 字节优先级，吃掉后继续等下一条。
        if (datatype == kXmlDataTypeMessage) {
            if (length < 4) {
                m_usable = false;
                if (error) *error = QStringLiteral("DA 日志包长度异常（%1）").arg(length);
                return false;
            }
            const quint32 textLen = length - 4;
            if (textLen > static_cast<quint32>(kXmlMaxFrameBytes)) {
                m_usable = false;
                if (error) *error = QStringLiteral("DA 日志包过长（%1 字节）").arg(textLen);
                return false;
            }
            // 优先级 4 字节 + 正文，一起读掉（必须整段消费，否则下一帧从中间开始）。
            const QByteArray msg = m_tp->readExact(static_cast<int>(length), m_timeoutMs);
            if (static_cast<quint32>(msg.size()) != length) {
                m_usable = false;
                if (error) *error = QStringLiteral("DA 日志包读取不完整");
                return false;
            }
            // 日志正文从第 4 字节起；去掉结尾 NUL 后作为 info 行吐出去。
            QByteArray text = msg.mid(4);
            while (text.endsWith('\0')) text.chop(1);
            if (!text.isEmpty()) {
                emit logLine(QStringLiteral("info"),
                             QStringLiteral("[DA] %1").arg(QString::fromUtf8(text).trimmed()));
            }
            continue;   // 继续等下一条真正的应答
        }

        // ③ ProtocolFlow：这就是应答。
        if (length > static_cast<quint32>(kXmlMaxFrameBytes)) {
            m_usable = false;
            if (error) *error = QStringLiteral("应答包过长（%1 字节，上限 %2）")
                                    .arg(length)
                                    .arg(kXmlMaxFrameBytes);
            return false;
        }
        QByteArray payload;
        if (length > 0) {
            payload = m_tp->readExact(static_cast<int>(length), m_timeoutMs);
            if (static_cast<quint32>(payload.size()) != length) {
                // 吃了一半 —— 帧边界不可信，必须废会话。
                m_usable = false;
                if (error) {
                    *error = QStringLiteral("应答正文读取不完整（%1/%2 字节）")
                                 .arg(payload.size())
                                 .arg(length);
                }
                return false;
            }
        }
        // 文本协议的 payload 以 NUL 结尾，去掉。
        // 🔴 数据帧例外：二进制内容里的 0x00 是有效字节，削掉就是数据损坏。
        if (!rawData) {
            while (payload.endsWith('\0')) payload.chop(1);
        }
        if (out) *out = payload;
        return true;
    }

    if (error) *error = QStringLiteral("连续跳过 %1 个 DA 日志包仍未收到应答").arg(kMaxSkippedMessages);
    return false;
}

// 发一条命令：12 字节包头 + (XML 文本 + NUL)。
bool XmlSession::sendCommand(const QString& cmd, QString* response, QString* error)
{
    if (response) response->clear();
    if (error) error->clear();

    if (!m_usable) {
        if (error) {
            *error = QStringLiteral("文本 DA 会话已失效（帧边界不再可信），必须重新连接后再发命令");
        }
        return false;
    }
    if (!m_tp || !m_tp->isOpen()) {
        if (error) *error = QStringLiteral("文本 DA 通道未打开");
        return false;
    }
    if (cancelled()) {
        if (error) *error = QStringLiteral("已取消");
        return false;
    }

    // 调用方多给了一个结尾 NUL 也不计较，先削掉再判空。
    QByteArray body = cmd.toUtf8();
    while (body.endsWith(kXmlTerminator)) body.chop(1);
    if (body.trimmed().isEmpty()) {
        if (error) *error = QStringLiteral("命令体为空");
        return false;
    }
    // 命令体里再带 NUL 会把帧从中间截断（设备侧只看到前半段）。必须是错误，
    // 不能悄悄发出去 —— 这类半截命令在真机上表现为"DA 不响应"，最难查。
    if (body.contains(kXmlTerminator)) {
        if (error) *error = QStringLiteral("命令体含 NUL，会把帧从中间截断");
        return false;
    }

    // 文本 payload 以 NUL 结尾（长度含这个 NUL）。
    body.append(kXmlTerminator);

    QByteArray header(kXmlPacketHeaderLen, '\0');
    qToLittleEndian<quint32>(kXmlPacketMagic, header.data());
    qToLittleEndian<quint32>(kXmlDataTypeFlow, header.data() + 4);
    qToLittleEndian<quint32>(static_cast<quint32>(body.size()), header.data() + 8);

    // 发之前丢掉已知残留：上一次超时留下的半帧不能被当成本帧应答。
    m_tp->clear();

    if (!m_tp->write(header) || !m_tp->write(body)) {
        m_usable = false;
        if (error) *error = QStringLiteral("发送命令失败：%1").arg(m_tp->lastError());
        emit logLine(QStringLiteral("error"),
                     QStringLiteral("文本命令「%1」发送失败").arg(brief(cmd)));
        return false;
    }

    QByteArray raw;
    if (!readFrame(&raw, error)) {
        // readFrame 内部该置 usable=false 的地方已经置了；这里不再重复判断。
        if (error && error->isEmpty()) *error = QStringLiteral("读取应答失败");
        emit logLine(QStringLiteral("error"),
                     QStringLiteral("文本命令「%1」失败：%2")
                         .arg(brief(cmd), (error && !error->isEmpty()) ? *error : QString()));
        return false;
    }

    if (raw.isEmpty()) {
        // 收全了但内容为空（payload 只有一个 NUL）。传输层仍算"收到一帧"，返回 true，
        // 由 resultOk() 判失败 —— 传输层不该替调用方解释语义。
        emit logLine(QStringLiteral("warning"),
                     QStringLiteral("文本命令「%1」收到空应答帧").arg(brief(cmd)));
    }

    if (response) *response = QString::fromUtf8(raw);
    return true;
}

// ── 数据帧层原语 ────────────────────────────────────────────────────────────

bool XmlSession::sendText(const QString& text, QString* error)
{
    if (error) error->clear();
    if (!m_usable) {
        if (error) *error = QStringLiteral("XML DA 会话已失效，必须重新连接");
        return false;
    }
    if (!m_tp || !m_tp->isOpen()) {
        if (error) *error = QStringLiteral("XML DA 通道未打开");
        return false;
    }
    if (cancelled()) {
        if (error) *error = QStringLiteral("已取消");
        return false;
    }

    QByteArray body = text.toUtf8();
    while (body.endsWith(kXmlTerminator)) body.chop(1);
    if (body.contains(kXmlTerminator)) {
        if (error) *error = QStringLiteral("裸帧内容含 NUL");
        return false;
    }
    body.append(kXmlTerminator);

    QByteArray header(kXmlPacketHeaderLen, '\0');
    qToLittleEndian<quint32>(kXmlPacketMagic, header.data());
    qToLittleEndian<quint32>(kXmlDataTypeFlow, header.data() + 4);
    qToLittleEndian<quint32>(static_cast<quint32>(body.size()), header.data() + 8);

    if (!m_tp->write(header) || !m_tp->write(body)) {
        // 写失败 = 可能只发了一半 → 帧边界不再可信。
        m_usable = false;
        if (error) *error = QStringLiteral("发送握手帧失败：%1").arg(m_tp->lastError());
        return false;
    }
    return true;
}

bool XmlSession::ack(QString* error)
{
    return sendText(QStringLiteral("OK"), error);
}

bool XmlSession::ackValue(quint64 value, QString* error)
{
    return sendText(QStringLiteral("OK@0x%1").arg(value, 0, 16), error);
}

bool XmlSession::readDataPacket(QByteArray* out, QString* error)
{
    return readFrame(out, error, /*rawData=*/true);
}

bool XmlSession::sendDataPacket(const QByteArray& payload, QString* error)
{
    if (error) error->clear();
    if (!m_usable) {
        if (error) *error = QStringLiteral("XML DA 会话已失效，必须重新连接");
        return false;
    }
    if (!m_tp || !m_tp->isOpen()) {
        if (error) *error = QStringLiteral("XML DA 通道未打开");
        return false;
    }
    const int cap = m_tp->maxWritePacket();
    if (cap > 0 && payload.size() > cap) {
        // 超包长会让 DA 侧拼帧错乱 —— 必须是调用方的错误，不能悄悄截断。
        if (error) {
            *error = QStringLiteral("数据包 %1 字节超过通道上限 %2，调用方必须先分块")
                         .arg(payload.size())
                         .arg(cap);
        }
        return false;
    }

    QByteArray header(kXmlPacketHeaderLen, '\0');
    qToLittleEndian<quint32>(kXmlPacketMagic, header.data());
    qToLittleEndian<quint32>(kXmlDataTypeFlow, header.data() + 4);
    qToLittleEndian<quint32>(static_cast<quint32>(payload.size()), header.data() + 8);

    if (!m_tp->write(header) || !m_tp->write(payload)) {
        m_usable = false;
        if (error) *error = QStringLiteral("发送数据包失败：%1").arg(m_tp->lastError());
        return false;
    }
    return true;
}

QString XmlSession::commandOf(const QString& response)
{
    return fieldValue(response, QStringLiteral("command")).trimmed();
}

bool XmlSession::readResponse(QString* response, QString* error)
{
    if (response) response->clear();
    if (error) error->clear();
    if (!m_usable) {
        if (error) *error = QStringLiteral("XML DA 会话已失效，必须重新连接");
        return false;
    }
    if (!m_tp || !m_tp->isOpen()) {
        if (error) *error = QStringLiteral("XML DA 通道未打开");
        return false;
    }
    QByteArray raw;
    if (!readFrame(&raw, error)) {
        if (error && error->isEmpty()) *error = QStringLiteral("读取应答失败");
        return false;
    }
    if (response) *response = QString::fromUtf8(raw);
    return true;
}

// ── 应答解析 ────────────────────────────────────────────────────────────────

QString XmlSession::fieldValue(const QString& response, const QString& field)
{
    const QString name = field.trimmed();
    if (response.isEmpty() || name.isEmpty()) return QString();
    // 名字里带尖括号/斜杠只可能来自调用方拼错，直接当"找不到"。
    if (name.contains(QLatin1Char('<')) || name.contains(QLatin1Char('>'))
        || name.contains(QLatin1Char('/'))) {
        return QString();
    }

    const QString openTag = QStringLiteral("<") + name;
    const QString closeTag = QStringLiteral("</") + name;

    int from = 0;
    while (true) {
        // 大小写不敏感地找开标签，但**下标始终是原串的下标**
        // （先 toLower() 再找不可靠：toLower 不保证长度不变）。
        const int open = response.indexOf(openTag, from, Qt::CaseInsensitive);
        if (open < 0) return QString();

        const int afterName = open + openTag.size();
        if (afterName >= response.size() || !isTagNameEnd(response.at(afterName))) {
            from = open + 1; // `<size_x>` 之类的近似标签，继续往后找
            continue;
        }

        // 跳过属性直到 '>'；途中遇到 "/>" 说明是空元素，没有取值。
        int pos = afterName;
        bool tagClosed = false;
        while (pos < response.size()) {
            const QChar ch = response.at(pos);
            if (ch == QLatin1Char('/') && pos + 1 < response.size()
                && response.at(pos + 1) == QLatin1Char('>')) {
                return QString(); // <field/>：自闭合，没有内容
            }
            if (ch == QLatin1Char('>')) {
                ++pos;
                tagClosed = true;
                break;
            }
            ++pos;
        }
        if (!tagClosed) return QString(); // 标签都没闭合，这帧不完整

        // 闭合标签同样要整词匹配（`</result_code>` 不是 `</result>`）。
        int close = pos;
        while (true) {
            close = response.indexOf(closeTag, close, Qt::CaseInsensitive);
            if (close < 0) return QString(); // 没有闭合标签 → 不瞎猜内容
            const int closeNameEnd = close + closeTag.size();
            if (closeNameEnd < response.size() && isTagNameEnd(response.at(closeNameEnd))) break;
            close = closeNameEnd;
        }
        return response.mid(pos, close - pos).trimmed();
    }
}

bool XmlSession::resultOk(const QString& response, QString* detail)
{
    if (detail) detail->clear();

    const QString text = response.trimmed();
    if (text.isEmpty()) {
        if (detail) *detail = QStringLiteral("应答为空");
        return false;
    }

    // ① 显式失败优先：ERR!<原因>
    if (text.startsWith(QStringLiteral("ERR!"), Qt::CaseInsensitive)) {
        const QString why = text.mid(4).trimmed();
        if (detail) *detail = why.isEmpty() ? QStringLiteral("DA 返回 ERR!（未给原因）") : why;
        return false;
    }

    // ② result 字段：`<result>OK</result>` 与裸 `result=OK` 两种写法都认。
    QString value = fieldValue(text, QStringLiteral("result"));
    if (value.isEmpty()) value = plainKeyValue(text, QStringLiteral("result"));
    if (!value.isEmpty()) {
        if (value.compare(QStringLiteral("OK"), Qt::CaseInsensitive) == 0) return true;
        if (value.startsWith(QStringLiteral("ERR!"), Qt::CaseInsensitive)) {
            const QString why = value.mid(4).trimmed();
            if (detail) {
                *detail = why.isEmpty() ? QStringLiteral("DA 返回 result=ERR!（未给原因）") : why;
            }
            return false;
        }
        // `result=` 出现了但值不是 OK：这是 DA 在说"不成功"，不能当成功。
        if (detail) *detail = QStringLiteral("无法识别的 result 值：%1").arg(value);
        return false;
    }

    // ③ 裸 ACK。只认"整帧就是 ACK"：`ACK:xxx` / `ACK xxx` 这类带尾巴的写法未获
    //    公开资料确认，宁可判失败也不要把失败当成功（把失败当成功 = 用户以为刷好了）。
    if (text.compare(QStringLiteral("ACK"), Qt::CaseInsensitive) == 0) return true;

    if (detail) {
        *detail = QStringLiteral("应答里既没有 ACK 也没有 result=OK，无法判定成功：%1")
                      .arg(brief(text));
    }
    return false;
}

} // namespace kc::mtk
