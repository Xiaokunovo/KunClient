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

    QString detail;
    if (!XmlSession::resultOk(resp, &detail)) {
        if (error) {
            *error = detail.isEmpty() ? QStringLiteral("%1：DA 拒绝了这条命令").arg(what)
                                      : QStringLiteral("%1：%2").arg(what, detail);
        }
        emit logLine(QStringLiteral("error"), QStringLiteral("%1 失败：%2").arg(what, detail));
        return false;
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

        const quint64 remain = length - sent;
        const int want = static_cast<int>(qMin<quint64>(packetLen, remain));
        QByteArray chunk = source->read(want);
        if (chunk.isEmpty()) {
            if (error) *error = QStringLiteral("写存储：数据源提前结束（已发 %1 / %2）")
                                    .arg(sent).arg(length);
            return false;
        }
        // 最后一个不满包要补齐，否则 DA 侧可能等不满一包。
        if (static_cast<quint64>(chunk.size()) < remain && chunk.size() < want) {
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
