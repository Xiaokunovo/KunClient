#include "edl/xmlreader.h"

#include <cctype>

namespace swt::edl {
namespace {

std::string decodeEntities(std::string s)
{
    auto rep = [&s](const char* from, const char* to) {
        std::string out;
        size_t p = 0;
        const std::string f(from);
        while ((p = s.find(f, p)) != std::string::npos) {
            out += s.substr(0, p);
            out += to;
            s.erase(0, p + f.size());
            p = 0;
        }
        return s;
    };
    s = rep("&lt;", "<");
    s = rep("&gt;", ">");
    s = rep("&quot;", "\"");
    s = rep("&apos;", "'");
    s = rep("&amp;", "&");
    return s;
}

} // namespace

void QXmlStreamReader::parse()
{
    m_events.clear();
    m_error = {};
    m_hasError = false;
    m_line = 1;
    m_col = 1;
    size_t i = 0, n = m_data.size();

    auto bump = [&](size_t count) {
        for (size_t k = 0; k < count; ++k) {
            if (m_data[i] == '\n') { ++m_line; m_col = 1; } else ++m_col;
            ++i;
        }
    };

    auto readName = [&]() -> std::string {
        size_t start = i;
        while (i < n) {
            char c = m_data[i];
            if (std::isalnum((unsigned char)c) || c == '_' || c == '-' || c == ':' || c == '.') ++i;
            else break;
        }
        return m_data.substr(start, i - start);
    };

    auto skipSpace = [&]() { while (i < n && std::isspace((unsigned char)m_data[i])) bump(1); };

    auto readString = [&]() -> std::string {
        // 假定 i 已经在引号上
        if (m_data[i] != '"' && m_data[i] != '\'') return {};
        char quote = m_data[i];
        bump(1);
        size_t start = i;
        while (i < n && m_data[i] != quote) bump(1);
        std::string val = m_data.substr(start, i - start);
        if (i < n) bump(1);
        return decodeEntities(val);
    };

    auto readAttrs = [&](QXmlStreamAttributes& attrs) {
        // 在 tag 内容中（i 在 '>' 或 '/' 之前）：读 name="value" 列表
        for (;;) {
            skipSpace();
            if (i >= n || m_data[i] == '/' || m_data[i] == '>') break;
            std::string name = readName();
            if (name.empty()) { if (i < n) bump(1); continue; }
            skipSpace();
            if (i < n && m_data[i] == '=') {
                bump(1);
                skipSpace();
                std::string v = readString();
                attrs.add(QString(name), QString(v));
            }
        }
    };

    while (i < n) {
        // 定位 '<'
        size_t lt = m_data.find('<', i);
        if (lt == std::string::npos) break;
        bump(lt - i);
        if (i >= n) break;
        // 跳过注释 / 处理指令 / CDATA
        if (m_data.compare(i, 4, "<!--") == 0) {
            size_t end = m_data.find("-->", i);
            if (end == std::string::npos) { m_hasError = true; m_error = "XML 注释未闭合"; break; }
            bump(end + 3 - i);
            continue;
        }
        if (m_data.compare(i, 2, "<?") == 0) {
            size_t end = m_data.find("?>", i);
            if (end == std::string::npos) { m_hasError = true; m_error = "XML 处理指令未闭合"; break; }
            bump(end + 2 - i);
            continue;
        }
        size_t tagEnd = m_data.find('>', i);
        if (tagEnd == std::string::npos) { m_hasError = true; m_error = "XML 标签未闭合"; break; }
        bool selfClosing = (m_data[tagEnd - 1] == '/');
        bool endTag = (i < n && m_data[i] == '<' && i + 1 < n && m_data[i + 1] == '/');

        XmlEvent ev;
        if (m_data[i] == '<' && i + 1 < n && m_data[i + 1] == '/') {
            // </name>
            bump(2);   // '</'
            skipSpace();
            std::string name = readName();
            skipSpace();
            ev.type = XmlEvent::EndElement;
            ev.name = QString(name);
            bump(tagEnd + 1 - i);   // 跳到 tagEnd+1
            m_events.push_back(ev);
            continue;
        }

        // 开始标签或自闭合
        ev.type = XmlEvent::StartElement;
        bump(1);  // '<'
        skipSpace();
        ev.name = QString(readName());
        QXmlStreamAttributes attrs;
        readAttrs(attrs);
        skipSpace();
        if (i < n && m_data[i] == '/') { bump(1); selfClosing = true; }
        skipSpace();
        if (i < n && m_data[i] == '>') bump(1);
        ev.attrs = attrs;
        m_events.push_back(ev);
        if (selfClosing) {
            XmlEvent end;
            end.type = XmlEvent::EndElement;
            end.name = ev.name;
            m_events.push_back(end);
        }
    }

    m_index = 0;
    m_current = {};
}

} // namespace swt::edl
