// swt::edl 迷你 XML pull-parser（Qt-free）—— rawprogram / Firehose 响应口径。
// 一次性解析成事件流缓存：小文档（<几MB）行之有效；功能对齐 QXmlStreamReader 本代码用到的子集。
#pragma once

#include "qtcompat.h"

#include <vector>
#include <string>
#include <cstdint>

namespace swt::edl {

struct QXmlStreamAttribute {
    QString n;
    QString v;
    QString name() const { return n; }
    QString value() const { return v; }
};

class QXmlStreamAttributes {
public:
    void add(const QString& name, const QString& value) { m_items.push_back({name, value}); }
    QString value(const QString& name) const
    {
        for (const auto& a : m_items)
            if (a.n.compare(name, Qt::CaseInsensitive) == 0) return a.v;
        return {};
    }
    qint64 size() const { return static_cast<qint64>(m_items.size()); }
private:
    std::vector<QXmlStreamAttribute> m_items;
};

struct XmlEvent {
    enum Type { StartElement, EndElement, Text } type = Text;
    QString name;
    QXmlStreamAttributes attrs;
};

class QXmlStreamReader {
public:
    explicit QXmlStreamReader(const QString& xml) : m_data(xml.toStdString()) { parse(); }
    explicit QXmlStreamReader(const QByteArray& xml) : QXmlStreamReader(QString(xml.str())) {}
    explicit QXmlStreamReader(const std::string& xml) : QXmlStreamReader(QString(xml)) {}

    bool atEnd() const { return m_index >= m_events.size(); }
    bool isStartElement() const { return m_current.type == XmlEvent::StartElement; }
    bool isEndElement() const { return m_current.type == XmlEvent::EndElement; }
    QString name() const { return m_current.name; }
    QXmlStreamAttributes attributes() const { return m_current.attrs; }
    bool hasError() const { return m_hasError; }
    QString errorString() const { return m_error; }
    qint64 lineNumber() const { return m_line; }
    qint64 columnNumber() const { return m_col; }
    void readNext()
    {
        if (atEnd()) return;
        m_current = m_events[m_index++];
        if (atEnd()) m_current = {};
    }

private:
    void parse();
    std::string m_data;
    std::vector<XmlEvent> m_events;
    size_t m_index = 0;
    XmlEvent m_current;
    bool m_hasError = false;
    QString m_error;
    qint64 m_line = 1, m_col = 1;
};

} // namespace swt::edl
