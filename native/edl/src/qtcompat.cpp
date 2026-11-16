// swt::edl Qt 兼容层实现
#include "edl/qtcompat.h"

#include <cstring>
#include <cwchar>
#include <limits>

namespace swt::edl {
namespace {

bool eqCi(std::string_view a, std::string_view b)
{
    if (a.size() != b.size()) return false;
    for (size_t i = 0; i < a.size(); ++i)
        if (std::tolower((unsigned char)a[i]) != std::tolower((unsigned char)b[i])) return false;
    return true;
}

void ciLower(std::string& s) { for (char& c : s) c = (char)std::tolower((unsigned char)c); }

} // namespace

// ── QString 查询 ──────────────────────────────────────────────────────────
bool QString::contains(const char* s, Qt::CaseSensitivity cs) const
{
    if (!s || !*s) return true;
    if (cs == Qt::CaseSensitive) return m_.find(s) != std::string::npos;
    std::string tmp = m_, pat = s;
    ciLower(tmp); ciLower(pat);
    return tmp.find(pat) != std::string::npos;
}

bool QString::startsWith(const char* s, Qt::CaseSensitivity cs) const
{
    if (!s || !*s) return true;
    const size_t n = std::strlen(s);
    if (n > m_.size()) return false;
    if (cs == Qt::CaseInsensitive) return eqCi(std::string_view(m_).substr(0, n), std::string_view(s, n));
    return m_.compare(0, n, s) == 0;
}

bool QString::endsWith(const char* s, Qt::CaseSensitivity cs) const
{
    if (!s || !*s) return true;
    const size_t n = std::strlen(s);
    if (n > m_.size()) return false;
    if (cs == Qt::CaseInsensitive) return eqCi(std::string_view(m_).substr(m_.size() - n), std::string_view(s, n));
    return m_.compare(m_.size() - n, n, s) == 0;
}

int QString::compare(const QString& o, Qt::CaseSensitivity cs) const
{
    if (cs == Qt::CaseSensitive) return m_.compare(o.m_);
    std::string a = m_, b = o.m_; ciLower(a); ciLower(b); return a.compare(b);
}

QString QString::section(char sep, int from, int to) const
{
    // Qt 语义（简化）：按 sep 切分，取 [from, to]（负数从末尾算）
    std::vector<std::string> parts;
    size_t pos = 0, cur = 0;
    while (cur <= m_.size()) {
        size_t next = m_.find(sep, cur);
        parts.push_back(m_.substr(cur, next == std::string::npos ? std::string::npos : next - cur));
        if (next == std::string::npos) break;
        cur = next + 1;
    }
    const int count = (int)parts.size();
    if (from < 0) from = count + from;
    if (to   < 0) to   = count + to;
    if (from > to || from >= count) return {};
    to = std::min(to, count - 1);
    std::string out;
    for (int i = from; i <= to; ++i) { out += parts[i]; if (i < to) out += sep; }
    return out;
}

std::vector<QString> QString::split(char sep, Qt::CaseSensitivity /*flags*/) const
{
    std::vector<QString> parts;
    size_t i = 0;
    while (i < m_.size()) {
        size_t next = m_.find(sep, i);
        std::string part = m_.substr(i, next == std::string::npos ? std::string::npos : next - i);
        size_t b = part.find_first_not_of(" \t\r\n");
        if (b != std::string::npos) parts.push_back(QString(part));
        if (next == std::string::npos) break;
        i = next + 1;
    }
    return parts;
}

uint64_t QString::parseULong(const std::string& s, int base, bool* ok)
{
    if (s.empty()) { if (ok) *ok = false; return 0; }
    try {
        size_t pos = 0;
        uint64_t v = std::stoull(s, &pos, base);
        if (pos != s.size()) { if (ok) *ok = false; return 0; }
        if (ok) *ok = true;
        return v;
    } catch (const std::exception&) { if (ok) *ok = false; return 0; }
}

int64_t QString::parseLong(const std::string& s, int base, bool* ok)
{
    if (s.empty()) { if (ok) *ok = false; return 0; }
    try {
        size_t pos = 0;
        int64_t v = std::stoll(s, &pos, base);
        if (pos != s.size()) { if (ok) *ok = false; return 0; }
        if (ok) *ok = true;
        return v;
    } catch (const std::exception&) { if (ok) *ok = false; return 0; }
}

double QString::parseD(const std::string& s, bool* ok)
{
    if (s.empty()) { if (ok) *ok = false; return 0.0; }
    try {
        size_t pos = 0;
        double v = std::stod(s, &pos);
        if (pos != s.size()) { if (ok) *ok = false; return 0.0; }
        if (ok) *ok = true;
        return v;
    } catch (const std::exception&) { if (ok) *ok = false; return 0.0; }
}

static std::string formatUIntField(uint64_t value, int fieldWidth, int base, char fill)
{
    std::string s;
    char buf[32];
    switch (base) {
    case 2: { s.clear(); uint64_t v = value; if (v == 0) s = "0"; else { while (v) { s.insert(s.begin(), char('0' + (v & 1))); v >>= 1; } } break; }
    case 8:  std::snprintf(buf, sizeof(buf), "%llo", (unsigned long long)value); s = buf; break;
    case 16: std::snprintf(buf, sizeof(buf), "%llx", (unsigned long long)value); s = buf; break;
    default: s = std::to_string(value);
    }
    if (fieldWidth > 0 && (int)s.size() < fieldWidth) s = std::string(fieldWidth - s.size(), fill) + s;
    return s;
}

QString QString::arg(uint32_t value, int fieldWidth, int base, char fill) const
{
    return replacePlaceholder(m_, 1, formatUIntField(value, fieldWidth, base, fill));
}
QString QString::arg(uint64_t value, int fieldWidth, int base, char fill) const
{
    return replacePlaceholder(m_, 1, formatUIntField(value, fieldWidth, base, fill));
}
QString QString::arg(int value, int fieldWidth, int base, char fill) const
{
    return replacePlaceholder(m_, 1, formatUIntField((uint64_t)(value < 0 ? 0 : value), fieldWidth, base, fill));
}

QString QString::replacePlaceholder(const std::string& fmt, int argIndex, const std::string& value)
{
    // Qt 语义：单参 arg() 替换「最低编号」的占位符（%1 < %2 < … %99），
    // 使链式 .arg(a).arg(b).arg(c) 依次填入 %1/%2/%3。
    for (int index = argIndex; index <= 99; ++index) {
        const std::string ph = "%" + std::to_string(index);
        if (fmt.find(ph) == std::string::npos) continue;
        std::string out = fmt;
        size_t p = 0;
        while ((p = out.find(ph, p)) != std::string::npos) {
            out.replace(p, ph.size(), value);
            p += value.size();
        }
        return out;
    }
    return QString(fmt);
}

} // namespace swt::edl

#include <windows.h>
#include <bcrypt.h>

namespace swt::edl {
namespace {
static std::vector<uint8_t> bcryptHash(const wchar_t* algo, const uint8_t* data, size_t size)
{
    BCRYPT_ALG_HANDLE hAlg = nullptr;
    if (BCryptOpenAlgorithmProvider(&hAlg, algo, nullptr, 0) != 0) return {};

    DWORD hashObjSize = 0, macSize = 0, cb = 0;
    BCryptGetProperty(hAlg, BCRYPT_OBJECT_LENGTH, (PUCHAR)&hashObjSize, sizeof(hashObjSize), &cb, 0);
    BCryptGetProperty(hAlg, BCRYPT_HASH_LENGTH, (PUCHAR)&macSize, sizeof(macSize), &cb, 0);

    std::vector<uint8_t> obj(hashObjSize);
    std::vector<uint8_t> hash(macSize);

    BCRYPT_HASH_HANDLE hHash = nullptr;
    if (BCryptCreateHash(hAlg, &hHash, obj.data(), hashObjSize, nullptr, 0, 0) != 0 || !hHash) {
        BCryptCloseAlgorithmProvider(hAlg, 0);
        return {};
    }
    BCryptHashData(hHash, const_cast<PUCHAR>(data), (ULONG)size, 0);
    BCryptFinishHash(hHash, hash.data(), macSize, 0);
    BCryptDestroyHash(hHash);
    BCryptCloseAlgorithmProvider(hAlg, 0);
    return hash;
}
} // namespace

std::vector<uint8_t> sha256Bytes(const uint8_t* data, size_t size)
{
    return bcryptHash(BCRYPT_SHA256_ALGORITHM, data, size);
}

std::vector<uint8_t> md5Bytes(const uint8_t* data, size_t size)
{
    return bcryptHash(BCRYPT_MD5_ALGORITHM, data, size);
}

swt::edl::QString::QString(const swt::edl::QByteArray& b) : m_(b.str()) {}
} // namespace swt::edl
