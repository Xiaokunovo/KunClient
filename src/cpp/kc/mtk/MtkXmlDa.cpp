#include "kc/mtk/MtkXmlDa.h"

#include "kc/mtk/MtkXmlSession.h"

#include <QIODevice>
#include <QStringList>
#include <QVector>

namespace kc::mtk {
namespace {

/// 转义 XML 文本节点里不能出现的字符。命令里的分区名来自 scatter / 用户输入，
/// 含 `&` 或 `<` 会把整条命令变成非法 XML，DA 直接不认。
QString xmlEscape(const QString& raw)
{
    QString out;
    out.reserve(raw.size());
    for (const QChar ch : raw) {
        switch (ch.unicode()) {
        case u'&':  out += QStringLiteral("&amp;"); break;
        case u'<':  out += QStringLiteral("&lt;"); break;
        case u'>':  out += QStringLiteral("&gt;"); break;
        case u'"':  out += QStringLiteral("&quot;"); break;
        case u'\'': out += QStringLiteral("&apos;"); break;
        default:    out += ch; break;
        }
    }
    return out;
}

/// 找 `<tag …>` 的**开标签**起点（大小写不敏感、整词匹配）。
/// 与 XmlSession::fieldValue 同一套「整词」纪律：找 `<size` 不能命中 `<size_x>`。
int findOpenTag(const QString& text, const QString& tag, int from)
{
    const QString needle = QStringLiteral("<") + tag;
    int at = from;
    while (true) {
        at = text.indexOf(needle, at, Qt::CaseInsensitive);
        if (at < 0) return -1;
        const int after = at + needle.size();
        if (after >= text.size()) return -1;
        const QChar next = text.at(after);
        if (next == u'>' || next == u'/' || next.isSpace()) return at;
        at += 1;
    }
}

} // namespace

XmlDa::XmlDa(XmlSession* session, QObject* parent)
    : QObject(parent)
    , m_session(session)
{
}

// ── 命令拼装 ────────────────────────────────────────────────────────────────

QString XmlDa::buildCommand(const QString& cmd, const QStringList& fields,
                            const QString& version)
{
    // 模板（固定顺序，公开协议事实）：
    //   <?xml version="1.0" encoding="utf-8"?>
    //   <da><version>1.0</version><command>CMD:XXX</command>[<arg>…</arg>]</da>
    QString xml = QStringLiteral("<?xml version=\"1.0\" encoding=\"utf-8\"?>"
                                 "<da><version>%1</version><command>CMD:%2</command>")
                      .arg(xmlEscape(version), xmlEscape(cmd));
    if (!fields.isEmpty()) {
        xml += QStringLiteral("<arg>");
        for (const QString& field : fields) xml += field;   // 已是 <k>v</k> 形式
        xml += QStringLiteral("</arg>");
    }
    xml += QStringLiteral("</da>");
    return xml;
}

QString XmlDa::field(const QString& name, const QString& value)
{
    return QStringLiteral("<%1>%2</%1>").arg(name, xmlEscape(value));
}

QString XmlDa::memTarget(quint64 addr, quint64 len)
{
    return QStringLiteral("MEM://0x%1:0x%2").arg(addr, 0, 16).arg(len, 0, 16);
}

// ── 公共发送 / 判定 ─────────────────────────────────────────────────────────

QString XmlDa::xmlHostCapability()
{
    // 协议事实：主机实现的能力位，字符串以公开命令表为准，不增减。
    return QStringLiteral("CMD:DOWNLOAD-FILE^1@CMD:FILE-SYS-OPERATION^1@"
                          "CMD:PROGRESS-REPORT^1@CMD:UPLOAD-FILE^1@");
}

bool XmlDa::tryReadTail(QString* response, int tailTimeoutMs)
{
    if (response) response->clear();
    if (!m_session) return false;
    const int saved = m_session->timeoutMs();
    m_session->setTimeoutMs(tailTimeoutMs);
    QString frame;
    QString readError;
    const bool ok = m_session->readResponse(&frame, &readError);
    m_session->setTimeoutMs(saved);
    if (ok && response) *response = frame;
    return ok;
}

bool XmlDa::run(const QString& xml, const QString& what, QString* response, QString* error)
{
    if (response) response->clear();
    if (error) error->clear();
    if (!m_session) {
        if (error) *error = QStringLiteral("%1：XML DA 会话不存在").arg(what);
        return false;
    }

    QString resp;
    if (!m_session->sendCommand(xml, &resp, error)) {
        if (error && error->isEmpty()) *error = QStringLiteral("%1：发送失败").arg(what);
        return false;
    }
    if (response) *response = resp;

    const QString first = resp.trimmed();
    // 帧 1 就报错 —— 失败快路径（把 DA 原文带出去）。
    if (first.startsWith(QStringLiteral("ERR!"), Qt::CaseInsensitive)) {
        const QString reason = first.mid(4).trimmed();
        if (error) {
            *error = QStringLiteral("%1：DA 报错：%2")
                         .arg(what, reason.isEmpty() ? QStringLiteral("ERR!（未给原因）") : reason);
        }
        emit logLine(QStringLiteral("error"), QStringLiteral("%1 失败：%2").arg(what, first.left(160)));
        return false;
    }
    // 裸 OK / ACK —— 单帧应答的开始；后面还有命令结果帧 + 复位帧。
    const bool bareFirst = first.compare(QStringLiteral("OK"), Qt::CaseInsensitive) == 0
                           || first.compare(QStringLiteral("ACK"), Qt::CaseInsensitive) == 0;
    if (!bareFirst) {
        // DA 没发裸 OK，而是直接回了完整 XML（带 <result>）——就地判定，
        // 帧已经消费干净，没有残帧会污染下一条命令。
        QString detail;
        if (XmlSession::resultOk(resp, &detail)) return true;
        if (error) {
            *error = detail.isEmpty() ? QStringLiteral("%1：DA 拒绝了这条命令").arg(what)
                                      : QStringLiteral("%1：%2").arg(what, detail);
        }
        emit logLine(QStringLiteral("error"),
                     QStringLiteral("%1 失败：%2").arg(what, detail.isEmpty() ? resp.left(160) : detail));
        return false;
    }

    // 帧 2：命令结果帧（CMD:END 等）。短窗口——读不到 = 单帧应答（假设备/旧 DA），
    // 容忍并视为成功（没有残帧污染下一条命令）；帧读到了却是 ERR! → 失败。
    QString tail1;
    if (!tryReadTail(&tail1)) {
        emit logLine(QStringLiteral("info"),
                     QStringLiteral("%1：DA 未发送命令结果帧，按单帧应答处理").arg(what));
        return true;
    }
    const QString t1 = tail1.trimmed();
    const int errAt = t1.indexOf(QStringLiteral("ERR!"), 0, Qt::CaseInsensitive);
    if (errAt >= 0) {
        const QString reason = t1.mid(errAt + 4).trimmed();
        if (error) {
            *error = QStringLiteral("%1：DA 报错：%2")
                         .arg(what, reason.isEmpty() ? t1.left(120) : reason);
        }
        emit logLine(QStringLiteral("error"), QStringLiteral("%1 失败：%2").arg(what, t1.left(160)));
        return false;
    }
    // 协议：主机 ACK 命令结果帧。
    if (!m_session->ack(error)) return false;

    // 帧 3：CMD:START 复位帧（可选）。协议：主机 ACK 之。
    QString tail2;
    if (tryReadTail(&tail2)) {
        const QString t2 = tail2.trimmed();
        const int errAt2 = t2.indexOf(QStringLiteral("ERR!"), 0, Qt::CaseInsensitive);
        if (errAt2 >= 0) {
            if (error) {
                *error = QStringLiteral("%1：DA 复位帧报错：%2")
                             .arg(what, t2.mid(errAt2 + 4).trimmed().left(120));
            }
            return false;
        }
        if (!m_session->ack(error)) return false;
    }
    return true;
}

// ── 会话命令 ────────────────────────────────────────────────────────────────

bool XmlDa::start(QString* error)
{
    return run(buildCommand(QStringLiteral("START")), QStringLiteral("开始 XML DA 会话"),
               nullptr, error);
}

bool XmlDa::end(QString* error)
{
    return run(buildCommand(QStringLiteral("END")), QStringLiteral("结束 XML DA 命令上下文"),
               nullptr, error);
}

bool XmlDa::clear(QString* error)
{
    return run(buildCommand(QStringLiteral("CLEAR")), QStringLiteral("擦除"), nullptr, error);
}

bool XmlDa::setHostInfo(const QString& stamp, QString* error)
{
    const QStringList fields{ field(QStringLiteral("info"), stamp) };
    return run(buildCommand(QStringLiteral("SET-HOST-INFO"), fields),
               QStringLiteral("上报主机信息"), nullptr, error);
}

bool XmlDa::announceHostCapabilities(const QString& capability, QString* error)
{
    const QStringList fields{
        field(QStringLiteral("host_capability"), capability)
    };
    return run(buildCommand(QStringLiteral("HOST-SUPPORTED-COMMANDS"), fields),
               QStringLiteral("上报主机能力"), nullptr, error);
}

bool XmlDa::setRuntimeParameter(bool initializeDram, QString* error)
{
    // 协议事实：本命令的 <version> 固定为 1.1（其余命令是 1.0）。
    const QString dram = initializeDram ? QStringLiteral("YES") : QStringLiteral("NO");
    QString xml = QStringLiteral("<?xml version=\"1.0\" encoding=\"utf-8\"?>"
                                 "<da><version>1.1</version>"
                                 "<command>CMD:SET-RUNTIME-PARAMETER</command>");
    xml += QStringLiteral("<arg>")
           + field(QStringLiteral("checksum_level"), QStringLiteral("NONE"))
           + field(QStringLiteral("battery_exist"), QStringLiteral("AUTO-DETECT"))
           + field(QStringLiteral("da_log_level"), QStringLiteral("INFO"))
           + field(QStringLiteral("log_channel"), QStringLiteral("UART"))
           + field(QStringLiteral("system_os"), QStringLiteral("LINUX"))
           + QStringLiteral("</arg>");
    xml += QStringLiteral("<adv>")
           + field(QStringLiteral("initialize_dram"), dram)
           + QStringLiteral("</adv></da>");
    return run(xml, QStringLiteral("设置 DA 运行参数"), nullptr, error);
}

bool XmlDa::notifyInitHw(QString* error)
{
    return run(buildCommand(QStringLiteral("NOTIFY-INIT-HW")),
               QStringLiteral("通知 DA 硬件初始化"), nullptr, error);
}

bool XmlDa::waitForStartAnnouncement(QString* frame, QString* error)
{
    if (frame) frame->clear();
    if (error) error->clear();
    if (!m_session) {
        if (error) *error = QStringLiteral("DA 上线宣告：XML DA 会话不存在");
        return false;
    }
    QString announcement;
    if (!m_session->readResponse(&announcement, error)) {
        if (error && error->isEmpty()) {
            *error = QStringLiteral("DA 起来后未等到 CMD:START 上线宣告帧");
        }
        return false;
    }
    const QString cmd = XmlSession::commandOf(announcement);
    if (!cmd.contains(QStringLiteral("START"), Qt::CaseInsensitive)) {
        if (error) {
            *error = QStringLiteral("DA 起来后发的不是 CMD:START（收到：%1）——按协议中止，"
                                    "不猜下一步该发什么").arg(announcement.left(160));
        }
        return false;
    }
    // 协议：主机收到上线宣告帧后必须回一帧 OK。
    if (!m_session->ack(error)) return false;
    if (frame) *frame = announcement;
    return true;
}

// ── 查询 ────────────────────────────────────────────────────────────────────

bool XmlDa::readPartitionTable(QVector<XmlPartitionEntry>* out, QString* error)
{
    if (out) out->clear();
    QString resp;
    if (!run(buildCommand(QStringLiteral("READ-PARTITION-TABLE")),
             QStringLiteral("读取分区表"), &resp, error)) {
        return false;
    }

    // 解析 `<pt><name>..</name><start>0x..</start><size>0x..</size></pt>`
    QVector<XmlPartitionEntry> parsed;
    int from = 0;
    while (true) {
        const int pt = findOpenTag(resp, QStringLiteral("pt"), from);
        if (pt < 0) break;
        const int ptEnd = resp.indexOf(QStringLiteral("</pt>"), pt, Qt::CaseInsensitive);
        if (ptEnd < 0) break;
        const QString block = resp.mid(pt, ptEnd - pt);

        XmlPartitionEntry entry;
        entry.name = XmlSession::fieldValue(block, QStringLiteral("name")).trimmed();
        const QString startText = XmlSession::fieldValue(block, QStringLiteral("start")).trimmed();
        const QString sizeText = XmlSession::fieldValue(block, QStringLiteral("size")).trimmed();
        bool okStart = false;
        bool okSize = false;
        entry.start = startText.toULongLong(&okStart, 0);
        entry.size = sizeText.toULongLong(&okSize, 0);
        if (!okStart) entry.start = 0;
        if (!okSize) entry.size = 0;
        if (!entry.name.isEmpty()) parsed.append(entry);
        from = ptEnd + 5;
    }

    if (parsed.isEmpty()) {
        // 应答合法但里面没有分区 —— 要么 DA 用别的字段名，要么这个 LUN 没表。
        // 不当传输失败，交给调用方判断；留一条日志便于排查。
        emit logLine(QStringLiteral("warning"),
                     QStringLiteral("分区表应答里没有解析到 <pt> 项（DA 可能用了不同字段名）"));
    }
    if (out) *out = parsed;
    return true;
}

bool XmlDa::getSysProperty(const QString& key, QString* value, QString* error)
{
    if (value) value->clear();
    const QStringList fields{ field(QStringLiteral("key"), key) };
    QString resp;
    if (!run(buildCommand(QStringLiteral("GET-SYS-PROPERTY"), fields),
             QStringLiteral("读取属性 %1").arg(key), &resp, error)) {
        return false;
    }
    // 属性值可能放在 <value> 里，也可能直接是 OK@… 之类的裸文本 ——
    // 先找 <value>，找不到就把整条应答（去掉 OK 前缀）当值。
    QString got = XmlSession::fieldValue(resp, QStringLiteral("value")).trimmed();
    if (got.isEmpty()) {
        got = resp.trimmed();
        if (got.startsWith(QStringLiteral("OK@"), Qt::CaseInsensitive)) got = got.mid(3);
        else if (got.compare(QStringLiteral("OK"), Qt::CaseInsensitive) == 0) got.clear();
    }
    if (value) *value = got;
    return true;
}

// ── 分区读写（完整数据帧流程）───────────────────────────────────────────────

QString XmlDa::storageNameForLun(StorageType type, quint32 lun)
{
    switch (type) {
    case StorageType::Emmc:
        if (lun == 0) return QStringLiteral("EMMC-USER");
        if (lun == 1) return QStringLiteral("EMMC-BOOT1");
        if (lun == 2) return QStringLiteral("EMMC-BOOT2");
        return QString();
    case StorageType::Ufs:
        // UFS 的逻辑单元直接用 LU 编号，常见的 0..7。
        if (lun > 7) return QString();
        return QStringLiteral("UFS-LU%1").arg(lun);
    default:
        return QString();
    }
}

bool XmlDa::readFlash(const QString& storage, quint64 offset, quint64 length,
                      QIODevice* destination, QString* error)
{
    if (error) error->clear();
    if (!m_session) {
        if (error) *error = QStringLiteral("读存储：XML DA 会话不存在");
        return false;
    }
    if (!destination || !destination->isWritable()) {
        if (error) *error = QStringLiteral("读存储：输出设备不可写");
        return false;
    }
    if (length == 0) {
        if (error) *error = QStringLiteral("读存储：长度为 0");
        return false;
    }

    // ① 发 READ-FLASH。`noack=true` 语义：DA 先回一个 "OK"，真正的命令结果
    //    （CMD:UPLOAD-FILE + packet_length）是**下一帧**。
    const QStringList fields{
        field(QStringLiteral("partition"), storage),
        QStringLiteral("<offset>0x%1</offset>").arg(offset, 0, 16),
        QStringLiteral("<length>0x%1</length>").arg(length, 0, 16),
        QStringLiteral("<target_file>ROM_0</target_file>"),
    };
    QString resp;
    if (!m_session->sendCommand(buildCommand(QStringLiteral("READ-FLASH"), fields), &resp, error)) {
        if (error && error->isEmpty()) *error = QStringLiteral("读存储：READ-FLASH 发送失败");
        return false;
    }

    // ② 取命令结果：期望 CMD:UPLOAD-FILE。
    QString cmdResp;
    if (!m_session->readResponse(&cmdResp, error)) {
        if (error && error->isEmpty()) *error = QStringLiteral("读存储：未收到命令结果");
        return false;
    }
    const QString cmd = XmlSession::commandOf(cmdResp);
    if (!cmd.contains(QStringLiteral("UPLOAD-FILE"), Qt::CaseInsensitive)) {
        QString detail;
        XmlSession::resultOk(cmdResp, &detail);
        if (error) {
            *error = QStringLiteral("读存储：DA 未进入数据传输（命令=%1，结果=%2）")
                         .arg(cmd.isEmpty() ? QStringLiteral("?") : cmd,
                              detail.isEmpty() ? cmdResp.left(120) : detail);
        }
        return false;
    }

    // ③ 期望 `OK@0x<总长>`：DA 告诉我们这次要推多少字节。
    QString lenResp;
    if (!m_session->readResponse(&lenResp, error)) {
        if (error && error->isEmpty()) *error = QStringLiteral("读存储：未收到长度宣告");
        return false;
    }
    if (!lenResp.trimmed().startsWith(QStringLiteral("OK@"), Qt::CaseInsensitive)) {
        if (error) {
            *error = QStringLiteral("读存储：长度宣告格式异常（%1）").arg(lenResp.left(80));
        }
        return false;
    }
    bool okLen = false;
    // 形如 OK@0x<hex>
    quint64 total = lenResp.trimmed().mid(3).trimmed().toULongLong(&okLen, 0);
    if (!okLen) {
        if (error) *error = QStringLiteral("读存储：长度宣告解析失败（%1）").arg(lenResp.left(80));
        return false;
    }

    // ④ 回 ACK，等 DA 的 OK，再 ACK 表示开始收。
    if (!m_session->ack(error)) return false;
    QString ready;
    if (!m_session->readResponse(&ready, error)) {
        if (error && error->isEmpty()) *error = QStringLiteral("读存储：等待 DA 就绪失败");
        return false;
    }
    if (!ready.contains(QStringLiteral("OK"), Qt::CaseInsensitive)) {
        if (error) *error = QStringLiteral("读存储：DA 未就绪（%1）").arg(ready.left(80));
        return false;
    }
    if (!m_session->ack(error)) return false;

    // ⑤ 逐块收数据。每块之后：ACK → 等 OK → （下一轮）。
    quint64 received = 0;
    while (received < total) {
        QByteArray chunk;
        if (!m_session->readDataPacket(&chunk, error)) {
            if (error && error->isEmpty()) *error = QStringLiteral("读存储：数据包读取失败");
            return false;
        }
        if (chunk.isEmpty()) {
            if (error) *error = QStringLiteral("读存储：收到空数据包");
            return false;
        }
        if (received + static_cast<quint64>(chunk.size()) > total) {
            // 多给了 = 对帧边界的理解有偏差，必须停下而不是截断吞掉。
            if (error) {
                *error = QStringLiteral("读存储：数据超出宣告长度（已收 %1 / 宣告 %2）")
                             .arg(received + static_cast<quint64>(chunk.size()))
                             .arg(total);
            }
            return false;
        }
        if (destination->write(chunk) != chunk.size()) {
            if (error) *error = QStringLiteral("读存储：写入输出设备失败");
            return false;
        }
        received += static_cast<quint64>(chunk.size());

        // 每块之后 ACK，并等 DA 的 OK。
        if (!m_session->ack(error)) return false;
        if (received < total) {
            QString okResp;
            if (!m_session->readResponse(&okResp, error)) {
                if (error && error->isEmpty()) *error = QStringLiteral("读存储：等块确认失败");
                return false;
            }
            if (!okResp.contains(QStringLiteral("OK"), Qt::CaseInsensitive)) {
                if (error) *error = QStringLiteral("读存储：DA 未确认数据块（%1）").arg(okResp.left(80));
                return false;
            }
        }
    }

    // ⑥ 收尾 ACK，然后读 DA 的结束命令（期望 CMD:END → CMD:START）。
    if (!m_session->ack(error)) return false;
    QString endResp;
    if (m_session->readResponse(&endResp, nullptr)) {
        const QString endCmd = XmlSession::commandOf(endResp);
        if (!endCmd.isEmpty()
            && !endCmd.contains(QStringLiteral("END"), Qt::CaseInsensitive)
            && !endCmd.contains(QStringLiteral("START"), Qt::CaseInsensitive)) {
            emit logLine(QStringLiteral("warning"),
                         QStringLiteral("读存储：收尾命令为 %1（期望 CMD:END/CMD:START）").arg(endCmd));
        }
    }
    emit logLine(QStringLiteral("info"),
                 QStringLiteral("读存储完成：%1 @0x%2，%3 字节")
                     .arg(storage)
                     .arg(offset, 0, 16)
                     .arg(received));
    return received == total;
}

bool XmlDa::writeFlash(const QString& storage, quint64 offset, quint64 length,
                       QIODevice* source, QString* error)
{
    if (error) error->clear();
    if (!m_session) {
        if (error) *error = QStringLiteral("写存储：XML DA 会话不存在");
        return false;
    }
    if (!source || !source->isReadable()) {
        if (error) *error = QStringLiteral("写存储：数据源不可读");
        return false;
    }
    if (length == 0) {
        if (error) *error = QStringLiteral("写存储：长度为 0");
        return false;
    }

    const QStringList fields{
        field(QStringLiteral("partition"), storage),
        QStringLiteral("<offset>0x%1</offset>").arg(offset, 0, 16),
        field(QStringLiteral("source_file"), memTarget(0, length)),
    };
    QString resp;
    if (!m_session->sendCommand(buildCommand(QStringLiteral("WRITE-FLASH"), fields), &resp, error)) {
        if (error && error->isEmpty()) *error = QStringLiteral("写存储：WRITE-FLASH 发送失败");
        return false;
    }

    // ② 期望 CMD:DOWNLOAD-FILE，里面带 packet_length。
    QString cmdResp;
    if (!m_session->readResponse(&cmdResp, error)) {
        if (error && error->isEmpty()) *error = QStringLiteral("写存储：未收到命令结果");
        return false;
    }
    const QString cmd = XmlSession::commandOf(cmdResp);
    if (!cmd.contains(QStringLiteral("DOWNLOAD-FILE"), Qt::CaseInsensitive)) {
        QString detail;
        XmlSession::resultOk(cmdResp, &detail);
        if (error) {
            *error = QStringLiteral("写存储：DA 未进入数据传输（命令=%1，结果=%2）")
                         .arg(cmd.isEmpty() ? QStringLiteral("?") : cmd,
                              detail.isEmpty() ? cmdResp.left(120) : detail);
        }
        return false;
    }
    // packet_length 由 DA 给；拿不到就用通道包长（保守）。
    bool okPacket = false;
    const QString packetText =
        XmlSession::fieldValue(cmdResp, QStringLiteral("packet_length")).trimmed();
    quint64 packetLen = packetText.toULongLong(&okPacket, 0);
    if (!okPacket || packetLen == 0) {
        packetLen = 0x400;   // 保守回退：XFlash 的默认包长
    }

    // ③ 宣告总长。
    if (!m_session->ackValue(length, error)) return false;
    QString ready;
    if (!m_session->readResponse(&ready, error)) {
        if (error && error->isEmpty()) *error = QStringLiteral("写存储：等待 DA 就绪失败");
        return false;
    }
    if (!ready.contains(QStringLiteral("OK"), Qt::CaseInsensitive)) {
        if (error) *error = QStringLiteral("写存储：DA 未就绪（%1）").arg(ready.left(80));
        return false;
    }

    // ④ 逐块发。每块之前先 `OK@0x0` 表示"我要发下一块了"。
    //    分块同时受 DA 报的 packet_length 和**通道单包上限**约束（LibUsb 直连的
    //    bulk 端点可能 < packet_length；超了 sendDataPacket 直接拒收）。
    const int channelCap = m_session->maxWritePacket();   // 0 = 不限
    quint64 sent = 0;
    while (sent < length) {
        if (!m_session->ackValue(0, error)) return false;
        QString goResp;
        if (!m_session->readResponse(&goResp, error)) {
            if (error && error->isEmpty()) *error = QStringLiteral("写存储：等待发块许可失败");
            return false;
        }
        if (!goResp.contains(QStringLiteral("OK"), Qt::CaseInsensitive)) {
            if (error) *error = QStringLiteral("写存储：DA 未允许发块（%1）").arg(goResp.left(80));
            return false;
        }

        quint64 want64 = qMin<quint64>(packetLen, length - sent);
        if (channelCap > 0) want64 = qMin<quint64>(want64, static_cast<quint64>(channelCap));
        const int want = static_cast<int>(want64);
        QByteArray chunk = source->read(want);
        if (chunk.isEmpty()) {
            if (error) *error = QStringLiteral("写存储：数据源提前结束（已发 %1 / %2）")
                                    .arg(sent).arg(length);
            return false;
        }
        // 最后一个不满包要补齐，否则 DA 侧可能等不满一包。
        if (static_cast<quint64>(chunk.size()) < length - sent && chunk.size() < want) {
            if (error) *error = QStringLiteral("写存储：数据源读到的字节数少于预期");
            return false;
        }
        if (!m_session->sendDataPacket(chunk, error)) return false;

        QString ackResp;
        if (!m_session->readResponse(&ackResp, error)) {
            if (error && error->isEmpty()) *error = QStringLiteral("写存储：等待块确认失败");
            return false;
        }
        if (!ackResp.contains(QStringLiteral("OK"), Qt::CaseInsensitive)) {
            if (error) *error = QStringLiteral("写存储：DA 未确认数据块（%1）").arg(ackResp.left(80));
            return false;
        }
        sent += static_cast<quint64>(chunk.size());
    }

    // ⑤ 收尾：读 CMD:END → 再读 CMD:START。
    QString endResp;
    if (!m_session->readResponse(&endResp, error)) {
        if (error && error->isEmpty()) *error = QStringLiteral("写存储：未收到结束命令");
        return false;
    }
    const QString endCmd = XmlSession::commandOf(endResp);
    if (!endCmd.isEmpty() && !endCmd.contains(QStringLiteral("END"), Qt::CaseInsensitive)) {
        if (error) *error = QStringLiteral("写存储：结束命令异常（%1）").arg(endCmd);
        return false;
    }
    QString startResp;
    if (m_session->readResponse(&startResp, nullptr)) {
        const QString startCmd = XmlSession::commandOf(startResp);
        if (!startCmd.isEmpty() && !startCmd.contains(QStringLiteral("START"), Qt::CaseInsensitive)) {
            emit logLine(QStringLiteral("warning"),
                         QStringLiteral("写存储：复位命令为 %1（期望 CMD:START）").arg(startCmd));
        }
    }
    emit logLine(QStringLiteral("info"),
                 QStringLiteral("写存储完成：%1 @0x%2，%3 字节")
                     .arg(storage)
                     .arg(offset, 0, 16)
                     .arg(sent));
    return sent == length;
}

// ── MEM:// 上传（stage-2 BOOT-TO / SLA 签名共用骨架）────────────────────────

bool XmlDa::uploadMemImage(const QString& xml, const QString& what,
                           const QByteArray& blob, QString* error)
{
    QString resp;
    if (!m_session->sendCommand(xml, &resp, error)) {
        if (error && error->isEmpty()) *error = QStringLiteral("%1：命令发送失败").arg(what);
        return false;
    }
    if (resp.trimmed().startsWith(QStringLiteral("ERR!"), Qt::CaseInsensitive)) {
        const QString reason = resp.trimmed().mid(4).trimmed();
        if (error) {
            *error = QStringLiteral("%1：DA 报错：%2")
                         .arg(what, reason.isEmpty() ? QStringLiteral("ERR!（未给原因）") : reason);
        }
        return false;
    }

    // ① 命令结果帧：期望 CMD:DOWNLOAD-FILE（带 packet_length）。
    //    容忍 DA 跳过裸 OK 帧直接给 DOWNLOAD-FILE（帧已消费）。
    QString cmdResp;
    if (XmlSession::commandOf(resp).contains(QStringLiteral("DOWNLOAD-FILE"), Qt::CaseInsensitive)) {
        cmdResp = resp;
    } else if (!m_session->readResponse(&cmdResp, error)) {
        if (error && error->isEmpty()) *error = QStringLiteral("%1：未等到 DOWNLOAD-FILE 宣告").arg(what);
        return false;
    }
    const QString cmd = XmlSession::commandOf(cmdResp);
    if (!cmd.contains(QStringLiteral("DOWNLOAD-FILE"), Qt::CaseInsensitive)) {
        // DA 拒了这次上传（典型：签名/SLA 校验没过）——把 DA 原文带出去。
        QString detail;
        XmlSession::resultOk(cmdResp, &detail);
        if (error) {
            *error = QStringLiteral("%1：DA 未进入数据传输（命令=%2，结果=%3）")
                         .arg(what,
                              cmd.isEmpty() ? QStringLiteral("?") : cmd,
                              detail.isEmpty() ? cmdResp.left(160) : detail);
        }
        return false;
    }
    // 协议：主机 ACK DOWNLOAD-FILE 宣告。
    if (!m_session->ack(error)) return false;

    // packet_length：DA 给的分块大小；拿不到用默认包长兜底。
    bool okPacket = false;
    quint64 packetLen =
        XmlSession::fieldValue(cmdResp, QStringLiteral("packet_length")).trimmed()
            .toULongLong(&okPacket, 0);
    if (!okPacket || packetLen == 0) packetLen = 0x1000;
    packetLen = qBound<quint64>(0x200, packetLen, 0x4000);

    // ② 宣告总长 → DA 回 OK。
    if (!m_session->ackValue(static_cast<quint64>(blob.size()), error)) return false;
    QString ready;
    if (!m_session->readResponse(&ready, error)) {
        if (error && error->isEmpty()) *error = QStringLiteral("%1：未等到长度确认").arg(what);
        return false;
    }
    if (!ready.contains(QStringLiteral("OK"), Qt::CaseInsensitive)) {
        if (error) *error = QStringLiteral("%1：DA 未确认总长（%2）").arg(what, ready.left(80));
        return false;
    }

    // ③ 逐块上传。每块之前主机发 OK@0x0 表示"我要发下一块了"。
    //    分块同时受 packet_length 与通道单包上限约束（LibUsb 直连的 bulk
    //    端点可能 < 0x1000；超了 sendDataPacket 直接拒收）。
    const int channelCap = m_session->maxWritePacket();   // 0 = 不限
    quint64 sent = 0;
    quint64 chunkSize = qMin<quint64>(packetLen, 0x4000);
    if (channelCap > 0) chunkSize = qMin<quint64>(chunkSize, static_cast<quint64>(channelCap));
    while (sent < static_cast<quint64>(blob.size())) {
        if (!m_session->ackValue(0, error)) return false;
        QString goResp;
        if (!m_session->readResponse(&goResp, error)) {
            if (error && error->isEmpty()) *error = QStringLiteral("%1：未等到发块许可").arg(what);
            return false;
        }
        if (!goResp.contains(QStringLiteral("OK"), Qt::CaseInsensitive)) {
            if (error) *error = QStringLiteral("%1：DA 未允许发块（%2）").arg(what, goResp.left(80));
            return false;
        }
        const int want = static_cast<int>(qMin<quint64>(chunkSize, static_cast<quint64>(blob.size()) - sent));
        const QByteArray chunk = blob.mid(static_cast<int>(sent), want);
        if (!m_session->sendDataPacket(chunk, error)) return false;
        QString ackResp;
        if (!m_session->readResponse(&ackResp, error)) {
            if (error && error->isEmpty()) *error = QStringLiteral("%1：未等到块确认").arg(what);
            return false;
        }
        if (!ackResp.contains(QStringLiteral("OK"), Qt::CaseInsensitive)) {
            if (error) *error = QStringLiteral("%1：DA 未确认数据块（%2）").arg(what, ackResp.left(80));
            return false;
        }
        sent += static_cast<quint64>(want);
    }

    // ④ 收尾：读 CMD:END → ACK → 读 CMD:START → ACK。
    QString endResp;
    if (!m_session->readResponse(&endResp, error)) {
        if (error && error->isEmpty()) {
            *error = QStringLiteral("%1：CMD:END 结束帧未收到 —— 无法确认 DA 已收完数据").arg(what);
        }
        return false;
    }
    if (endResp.contains(QStringLiteral("ERR!"), Qt::CaseInsensitive)) {
        const int at = endResp.indexOf(QStringLiteral("ERR!"), 0, Qt::CaseInsensitive);
        if (error) {
            *error = QStringLiteral("%1：DA 报错：%2")
                         .arg(what, endResp.mid(at + 4).trimmed().left(120));
        }
        return false;
    }
    if (!m_session->ack(error)) return false;
    QString startResp;
    if (m_session->readResponse(&startResp, nullptr)) {
        if (!startResp.contains(QStringLiteral("CMD:START"), Qt::CaseInsensitive)
            && !startResp.contains(QStringLiteral("START"), Qt::CaseInsensitive)) {
            emit logLine(QStringLiteral("warning"),
                         QStringLiteral("%1：复位帧不是 CMD:START（%2）")
                             .arg(what, startResp.left(80)));
        }
        if (!m_session->ack(error)) return false;
    } else {
        emit logLine(QStringLiteral("warning"),
                     QStringLiteral("%1：未等到复位帧（CMD:START）").arg(what));
    }
    return true;
}

// ── stage-2 引导（CMD:BOOT-TO）──────────────────────────────────────────────

bool XmlDa::bootToXml(quint64 addr, const QByteArray& da2, QString* error)
{
    if (error) error->clear();
    if (!m_session) {
        if (error) *error = QStringLiteral("引导 DA2：XML DA 会话不存在");
        return false;
    }
    if (da2.isEmpty()) {
        if (error) *error = QStringLiteral("引导 DA2：DA2 数据为空");
        return false;
    }

    // 协议事实：source_file 固定为 DA 侧 MEM:// 窗口地址 0x7fe83c09a04c（参考实现对
    // 该命令恒用同一窗口，没有随 SoC 变化的证据，照实沿用；改成别的地址只会破坏
    // 协议一致性）。
    const QString source = QStringLiteral("MEM://0x7fe83c09a04c:0x%1")
                               .arg(static_cast<quint64>(da2.size()), 0, 16);
    const QString xml = buildCommand(QStringLiteral("BOOT-TO"),
        { QStringLiteral("<at_address>0x%1</at_address>").arg(addr, 0, 16),
          QStringLiteral("<jmp_address>0x%1</jmp_address>").arg(addr, 0, 16),
          field(QStringLiteral("source_file"), source) });
    if (!uploadMemImage(xml, QStringLiteral("引导 DA2"), da2, error)) return false;
    emit logLine(QStringLiteral("success"),
                 QStringLiteral("DA2 已上线（%1 字节 @0x%2）")
                     .arg(da2.size()).arg(addr, 0, 16));
    return true;
}

// ── SLA 签名上传（用户自带签名）───────────────────────────────────────────

bool XmlDa::uploadSecurityFlashPolicy(const QByteArray& signature, QString* error)
{
    if (error) error->clear();
    if (!m_session) {
        if (error) *error = QStringLiteral("上传 SLA 签名：XML DA 会话不存在");
        return false;
    }
    if (signature.isEmpty()) {
        if (error) *error = QStringLiteral("上传 SLA 签名：签名数据为空");
        return false;
    }
    if (signature.size() > 0x10000) {
        if (error) {
            *error = QStringLiteral("上传 SLA 签名：签名超过 64 KiB（%1 字节），不像有效签名，拒绝发送")
                         .arg(signature.size());
        }
        return false;
    }

    // 协议事实：SECURITY-SET-FLASH-POLICY 用 MEM://0x8000000 作为 DA 侧签名窗口
    //（参考实现对该命令恒用同一窗口；签名字节完全由调用方提供，本实现不包含
    // 任何 MediaTek SLA 私钥 —— 上传的签名照样要过 DA 校验，错的照样失败）。
    const QString source = QStringLiteral("MEM://0x8000000:0x%1")
                               .arg(static_cast<quint64>(signature.size()), 0, 16);
    const QString xml = buildCommand(QStringLiteral("SECURITY-SET-FLASH-POLICY"),
        { field(QStringLiteral("source_file"), source) });
    return uploadMemImage(xml, QStringLiteral("上传 SLA 签名"), signature, error);
}

bool XmlDa::reboot(bool disconnect, QString* error)
{
    const QStringList fields{
        QStringLiteral("<action>%1</action>")
            .arg(disconnect ? QStringLiteral("DISCONNECT") : QStringLiteral("IMMEDIATE"))
    };
    return run(buildCommand(QStringLiteral("REBOOT"), fields),
               disconnect ? QStringLiteral("重启并断开") : QStringLiteral("重启"),
               nullptr, error);
}

} // namespace kc::mtk
