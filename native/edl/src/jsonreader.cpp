#include "edl/jsonreader.h"

namespace swt::edl {
namespace {

class Parser {
public:
    explicit Parser(const std::string& text) : m_text(text) {}

    bool parse(QJsonValue& out)
    {
        skipWs();
        if (!parseValue(out)) return false;
        skipWs();
        if (m_pos != m_text.size()) return fail("JSON 末尾有多余内容");
        return true;
    }

    std::string errorMessage;
    size_t errorOffset = 0;

private:
    const std::string& m_text;
    size_t m_pos = 0;

    bool fail(const char* msg) { errorMessage = msg; errorOffset = m_pos; return false; }
    void skipWs() { while (m_pos < m_text.size() && std::isspace((unsigned char)m_text[m_pos])) ++m_pos; }
    bool expect(char c)
    {
        skipWs();
        if (m_pos >= m_text.size() || m_text[m_pos] != c) return fail("JSON 语法错误");
        ++m_pos;
        return true;
    }

    bool parseValue(QJsonValue& out)
    {
        skipWs();
        if (m_pos >= m_text.size()) return fail("JSON 意外结束");
        char c = m_text[m_pos];
        switch (c) {
        case '{': return parseObject(out);
        case '[': return parseArray(out);
        case '"': { std::string s; if (!parseString(s)) return false; out = QJsonValue::fromString(s); return true; }
        case 't': if (matchKeyword("true")) return out = QJsonValue::fromBool(true), true; return fail("JSON 字面量错误");
        case 'f': if (matchKeyword("false")) return out = QJsonValue::fromBool(false), true; return fail("JSON 字面量错误");
        case 'n': if (matchKeyword("null")) { out = {}; return true; } return fail("JSON 字面量错误");
        default:
            if (c == '-' || std::isdigit((unsigned char)c)) return parseNumber(out);
            return fail("JSON 值起始字符非法");
        }
    }

    bool matchKeyword(const char* word)
    {
        size_t start = m_pos;
        while (*word && m_pos < m_text.size() && m_text[m_pos] == *word) { ++m_pos; ++word; }
        return *word == '\0';
    }

    bool parseObject(QJsonValue& out)
    {
        if (!expect('{')) return false;
        std::unordered_map<std::string, QJsonValue> obj;
        skipWs();
        if (m_pos < m_text.size() && m_text[m_pos] == '}') { ++m_pos; out = QJsonValue::fromObject(std::move(obj)); return true; }
        for (;;) {
            skipWs();
            if (m_pos >= m_text.size() || m_text[m_pos] != '"') return fail("JSON 对象键缺少引号");
            std::string key;
            if (!parseString(key)) return false;
            if (!expect(':')) return false;
            QJsonValue value;
            if (!parseValue(value)) return false;
            obj.emplace(std::move(key), std::move(value));
            skipWs();
            if (m_pos < m_text.size() && m_text[m_pos] == ',') { ++m_pos; continue; }
            if (m_pos < m_text.size() && m_text[m_pos] == '}') { ++m_pos; out = QJsonValue::fromObject(std::move(obj)); return true; }
            return fail("JSON 对象缺少 } 或 ,");
        }
    }

    bool parseArray(QJsonValue& out)
    {
        if (!expect('[')) return false;
        std::vector<QJsonValue> arr;
        skipWs();
        if (m_pos < m_text.size() && m_text[m_pos] == ']') { ++m_pos; out = QJsonValue::fromArray(std::move(arr)); return true; }
        for (;;) {
            QJsonValue value;
            if (!parseValue(value)) return false;
            arr.push_back(std::move(value));
            skipWs();
            if (m_pos < m_text.size() && m_text[m_pos] == ',') { ++m_pos; continue; }
            if (m_pos < m_text.size() && m_text[m_pos] == ']') { ++m_pos; out = QJsonValue::fromArray(std::move(arr)); return true; }
            return fail("JSON 数组缺少 ] 或 ,");
        }
    }

    static void appendUtf8(std::string& out, uint32_t codepoint)
    {
        if (codepoint <= 0x7F) { out += (char)codepoint; return; }
        if (codepoint <= 0x7FF) {
            out += (char)(0xC0 | (codepoint >> 6));
            out += (char)(0x80 | (codepoint & 0x3F));
            return;
        }
        if (codepoint <= 0xFFFF) {
            out += (char)(0xE0 | (codepoint >> 12));
            out += (char)(0x80 | ((codepoint >> 6) & 0x3F));
            out += (char)(0x80 | (codepoint & 0x3F));
            return;
        }
        out += (char)(0xF0 | (codepoint >> 18));
        out += (char)(0x80 | ((codepoint >> 12) & 0x3F));
        out += (char)(0x80 | ((codepoint >> 6) & 0x3F));
        out += (char)(0x80 | (codepoint & 0x3F));
    }

    bool parseString(std::string& out)
    {
        if (!expect('"')) return false;
        out.clear();
        while (m_pos < m_text.size()) {
            char c = m_text[m_pos++];
            if (c == '"') return true;
            if (c == '\\') {
                if (m_pos >= m_text.size()) return fail("JSON 转义未结束");
                char esc = m_text[m_pos++];
                switch (esc) {
                case '"': out += '"'; break;
                case '\\': out += '\\'; break;
                case '/': out += '/'; break;
                case 'b': out += '\b'; break;
                case 'f': out += '\f'; break;
                case 'n': out += '\n'; break;
                case 'r': out += '\r'; break;
                case 't': out += '\t'; break;
                case 'u': {
                    if (m_pos + 4 > m_text.size()) return fail("JSON \\u 转义长度不足");
                    uint32_t cp = 0;
                    for (int i = 0; i < 4; ++i) {
                        char h = m_text[m_pos++];
                        cp <<= 4;
                        if (h >= '0' && h <= '9') cp |= (uint32_t)(h - '0');
                        else if (h >= 'a' && h <= 'f') cp |= (uint32_t)(h - 'a' + 10);
                        else if (h >= 'A' && h <= 'F') cp |= (uint32_t)(h - 'A' + 10);
                        else return fail("JSON \\u 转义字符非法");
                    }
                    appendUtf8(out, cp);
                    break;
                }
                default: return fail("JSON 转义非法");
                }
                continue;
            }
            if ((unsigned char)c < 0x20) return fail("JSON 字符串含控制字符");
            out += c;
        }
        return fail("JSON 字符串未闭合");
    }

    bool parseNumber(QJsonValue& out)
    {
        size_t start = m_pos;
        if (m_text[m_pos] == '-') ++m_pos;
        bool anyDigit = false;
        while (m_pos < m_text.size() && std::isdigit((unsigned char)m_text[m_pos])) { ++m_pos; anyDigit = true; }
        bool isFloat = false;
        if (m_pos < m_text.size() && m_text[m_pos] == '.') {
            isFloat = true;
            ++m_pos;
            bool anyFrac = false;
            while (m_pos < m_text.size() && std::isdigit((unsigned char)m_text[m_pos])) { ++m_pos; anyFrac = true; }
            if (!anyFrac) return fail("JSON 小数缺少位数");
        }
        if (m_pos < m_text.size() && (m_text[m_pos] == 'e' || m_text[m_pos] == 'E')) {
            isFloat = true;
            ++m_pos;
            if (m_pos < m_text.size() && (m_text[m_pos] == '+' || m_text[m_pos] == '-')) ++m_pos;
            bool anyExp = false;
            while (m_pos < m_text.size() && std::isdigit((unsigned char)m_text[m_pos])) { ++m_pos; anyExp = true; }
            if (!anyExp) return fail("JSON 指数缺少位数");
        }
        if (!anyDigit) return fail("JSON 数字非法");
        const std::string token = m_text.substr(start, m_pos - start);
        double v = 0.0;
        try { v = std::stod(token); } catch (...) { return fail("JSON 数字非法"); }
        out = QJsonValue::fromDouble(v);
        return true;
    }
};

} // namespace

QJsonDocument QJsonDocument::fromJson(const QByteArray& data, QJsonParseError* error)
{
    try {
        Parser parser(data.str());
        QJsonValue root;
        if (!parser.parse(root)) {
            if (error) { error->setError(parser.errorMessage.c_str(), parser.errorOffset); }
            return {};
        }
        if (error) { error->error = 0; }
        return QJsonDocument(std::move(root));
    } catch (const std::exception& e) {
        if (error) { error->setError(e.what(), 0); }
        return {};
    }
}

} // namespace swt::edl
