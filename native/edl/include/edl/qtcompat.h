// swt::edl Qt 兼容层（Qt-free）—— 把 Qt 类型转成 std:: 等价物，
// 让 Qt 版引擎源码可以机械搬运（仅替换标准头文件 + 少量 API 对齐）。
// 本层不实现全部 Qt，只实现引擎源码实际用到的最小面。
#pragma once

#include <string>
#include <string_view>
#include <vector>
#include <cstdint>
#include <cstring>
#include <cctype>
#include <cstdlib>
#include <cstdio>
#include <algorithm>
#include <regex>
#include <set>
#include <map>
#include <unordered_map>
#include <unordered_set>
#include <limits>
#include <stdexcept>

namespace swt::edl {

// ─── std::hash<QString> 特化 ───
//（QString 本身不是 std::string 子类，需要告诉 unordered_map/set 怎么哈希）

using quint8     = uint8_t;
using quint16    = uint16_t;
using quint32    = uint32_t;
using quint64    = uint64_t;
using qint64     = int64_t;
using qint32     = int32_t;
using qsizetype  = int64_t;

struct QByteArrayView;

// ─── 字符串用小写标识符的枚举（Qt::CaseInsensitive 等）───────────────────
namespace Qt {
enum CaseSensitivity { CaseSensitive = 0, CaseInsensitive = 1 };
} // namespace Qt

// ─── QString（std::string 的 Qt 糖衣）─────────────────────────────────────
class QByteArray;
class QByteArrayView;

class QString {
public:
    QString() = default;
    QString(const char* s) : m_(s ? s : "") {}
    QString(char ch) : m_(1, ch) {}
    QString(const std::string& s) : m_(s) {}
    QString(std::string&& s) noexcept : m_(std::move(s)) {}
    QString(std::string_view s) : m_(s) {}
    QString(const class QByteArray& b);   // 实现于 QByteArray 定义之后

    // ── 转换 ──
    std::string const& toStdString() const noexcept { return m_; }
    QByteArray toUtf8() const;
    QByteArray toLatin1() const;
    QString toLower() const { return lower(m_); }
    QString toUpper() const { return upper(m_); }
    QString htmlEscaped() const { return *this; }          // 未实现转义，语义等同（引擎未用）
    QString trimmed() const { return trim(m_); }
    QString simplified() const { return trim(m_); }
    size_t size() const noexcept { return m_.size(); }
    size_t length() const noexcept { return m_.size(); }
    bool isEmpty() const noexcept { return m_.empty(); }
    bool isNull() const noexcept { return m_.empty(); }

    // ── 查询 ──
    bool contains(const char* s, Qt::CaseSensitivity cs = Qt::CaseSensitive) const;
    bool startsWith(const char* s, Qt::CaseSensitivity cs = Qt::CaseSensitive) const;
    bool startsWith(const QString& s, Qt::CaseSensitivity cs = Qt::CaseSensitive) const { return startsWith(s.c_str(), cs); }
    bool endsWith(const char* s, Qt::CaseSensitivity cs = Qt::CaseSensitive) const;
    bool endsWith(const QString& s, Qt::CaseSensitivity cs = Qt::CaseSensitive) const { return endsWith(s.c_str(), cs); }
    int compare(const QString& o, Qt::CaseSensitivity cs = Qt::CaseSensitive) const;
    size_t indexOf(const char* s, size_t from = 0) const
        { return m_.find(s, from); }
    size_t indexOf(const QString& s, size_t from = 0) const { return m_.find(s.m_, from); }
    size_t indexOf(char ch, size_t from = 0) const { return m_.find(ch, from); }
    size_t lastIndexOf(const char* s, size_t from = std::string::npos) const
        { size_t p = m_.rfind(s, from); return p == std::string::npos ? std::string::npos : p; }

    QString left(size_t n) const { return m_.substr(0, n); }
    QString chop(size_t n) const { return m_.size() >= n ? QString(m_.substr(0, m_.size() - n)) : QString{}; }
    std::vector<QString> split(char sep, Qt::CaseSensitivity flags = Qt::CaseSensitive) const;
    QString right(size_t n) const { return m_.size() <= n ? QString(m_) : QString(m_.substr(m_.size() - n)); }
    QString mid(size_t from, size_t len = std::string::npos) const {
        if (from >= m_.size()) return {};
        return len == std::string::npos ? QString(m_.substr(from)) : QString(m_.substr(from, len));
    }
    QString section(char sep, int from, int to) const;   // 未实现全部语义；引擎只用 (…, i, i) 取第 i 段
    QString sliced(size_t from, size_t len = std::string::npos) const { return mid(from, len); }

    QString remove(char ch) const { std::string s = m_; s.erase(std::remove(s.begin(), s.end(), ch), s.end()); return s; }
    QString remove(const QString& what) const {
        std::string s = m_;
        size_t p = 0; while ((p = s.find(what.m_, p)) != std::string::npos) s.erase(p, what.m_.size());
        return s;
    }
    QString replace(char from, char to) const {
        std::string s = m_; std::replace(s.begin(), s.end(), from, to); return s;
    }
    QString replace(const char* from, const char* to) const {
        std::string s = m_; size_t p = 0;
        const size_t flen = std::strlen(from); if (flen == 0) return s;
        while ((p = s.find(from, p)) != std::string::npos) { s.replace(p, flen, to); p += std::strlen(to); }
        return s;
    }
    QString replace(const QString& from, const std::string& to) const {
        return replace(from.c_str(), to.c_str());
    }
    QString append(const QString& o) const { return m_ + o.m_; }
    QString append(const char* s) const { return m_ + s; }
    QString prepend(const QString& o) const { return o.m_ + m_; }
    QString prepend(const char* s) const { return std::string(s) + m_; }

    QString truncate(size_t n) const { return m_.substr(0, n); }

    // ── 数值 ──
    uint32_t toUInt(bool* ok = nullptr, int base = 10) const { return (uint32_t)(parseULong(m_, base, ok)); }
    uint64_t toULongLong(bool* ok = nullptr, int base = 10) const { return parseULong(m_, base, ok); }
    uint64_t toULong(bool* ok = nullptr, int base = 10) const { return parseULong(m_, base, ok); }
    int toInt(bool* ok = nullptr, int base = 10) const { return (int)parseLong(m_, base, ok); }
    double toDouble(bool* ok = nullptr) const { return parseD(m_, ok); }

    static QString number(int v) { return std::to_string(v); }
    static QString number(uint32_t v) { return std::to_string(v); }
    static QString number(uint64_t v) { return std::to_string(v); }
    static QString number(int64_t v) { return std::to_string(v); }
    static QString number(double v, char /*fmt*/ = 'g', int precision = 6) {
        char buf[64]; std::snprintf(buf, sizeof(buf), "%.*g", precision, v); return buf;
    }

    static QString fromLatin1(const char* s) { return s ? QString(s) : QString(); }
    static QString fromUtf8(const char* s) { return s ? QString(s) : QString(); }
    static QString fromLatin1(const char* s, size_t n) { return s ? QString(std::string(s, n)) : QString(); }
    static QString fromUtf8(const char* s, size_t n) { return s ? QString(std::string(s, n)) : QString(); }
    static QString fromRawData(const char* s, size_t n) { return s ? QString(std::string(s, n)) : QString(); }

    // ── 格式化：arg(...) ──
    QString arg(const QString& a) const { return replacePlaceholder(m_, 1, a.m_); }
    QString arg(const char* a) const { return replacePlaceholder(m_, 1, std::string(a ? a : "")); }
    QString arg(int a) const { return replacePlaceholder(m_, 1, std::to_string(a)); }
    QString arg(uint32_t a) const { return replacePlaceholder(m_, 1, std::to_string(a)); }
    QString arg(uint64_t a) const { return replacePlaceholder(m_, 1, std::to_string(a)); }
    QString arg(int64_t a) const { return replacePlaceholder(m_, 1, std::to_string(a)); }
    QString arg(double a, char /*fmt*/ = 'g') const { return replacePlaceholder(m_, 1, std::to_string(a)); }
    QString arg(uint32_t value, int fieldWidth, int base, char fill = '0') const;
    QString arg(uint64_t value, int fieldWidth, int base, char fill = '0') const;
    QString arg(int value, int fieldWidth, int base, char fill = '0') const;

    char operator[](size_t i) const noexcept { return m_[i]; }
    char at(size_t i) const { return m_[i]; }
    const char* c_str() const noexcept { return m_.c_str(); }
    char front() const noexcept { return m_.front(); }
    char back() const noexcept { return m_.back(); }
    const char* data() const noexcept { return m_.data(); }
    std::string& str() noexcept { return m_; }
    const std::string& str() const noexcept { return m_; }

    QString& operator+=(const QString& r) { m_ += r.m_; return *this; }
    QString& operator+=(const char* r) { m_ += (r ? r : ""); return *this; }

    auto begin() noexcept { return m_.begin(); }
    auto begin() const noexcept { return m_.begin(); }
    auto end() noexcept { return m_.end(); }
    auto end() const noexcept { return m_.end(); }
    auto rbegin() noexcept { return m_.rbegin(); }
    auto rbegin() const noexcept { return m_.rbegin(); }
    auto rend() noexcept { return m_.rend(); }
    auto rend() const noexcept { return m_.rend(); }
    auto cbegin() const noexcept { return m_.cbegin(); }
    auto cend() const noexcept { return m_.cend(); }

    // < 比较（std::regex 用）
    bool operator==(const QString& o) const noexcept { return m_ == o.m_; }
    bool operator!=(const QString& o) const noexcept { return m_ != o.m_; }
    bool operator<(const QString& o) const noexcept { return m_ < o.m_; }
    bool operator<=(const QString& o) const noexcept { return m_ <= o.m_; }

private:
    static QString lower(std::string s) { for (char& c : s) c = (char)std::tolower((unsigned char)c); return s; }
    static QString upper(std::string s) { for (char& c : s) c = (char)std::toupper((unsigned char)c); return s; }
    static QString trim(std::string s) {
        size_t b = s.find_first_not_of(" \t\r\n");
        if (b == std::string::npos) return {};
        size_t e = s.find_last_not_of(" \t\r\n");
        return s.substr(b, e - b + 1);
    }
    static uint64_t parseULong(const std::string& s, int base, bool* ok);
    static int64_t  parseLong (const std::string& s, int base, bool* ok);
    static double   parseD    (const std::string& s, bool* ok);
    static QString  replacePlaceholder(const std::string& fmt, int argIndex, const std::string& value);

    std::string m_;
};

inline QString operator+(const QString& a, const QString& b) { return QString(a.str() + b.str()); }
inline QString operator+(const char* a, const QString& b) { return QString(std::string(a ? a : "") + b.str()); }
inline QString operator+(const QString& a, const char* b) { return QString(a.str() + (b ? b : "")); }

// ─── 加密摘要（Windows BCrypt） ───
std::vector<uint8_t> sha256Bytes(const uint8_t* data, size_t size);
std::vector<uint8_t> md5Bytes(const uint8_t* data, size_t size);

// ─── QByteArray（std::string 作为字节容器）───────────────────────────────
class QByteArrayView;

class QByteArray {
public:
    QByteArray() = default;
    QByteArray(const char* s) : m_(s ? s : "") {}
    QByteArray(const char* s, size_t n) : m_(s ? s : "", n) {}
    QByteArray(size_t n, char ch) : m_(n, ch) {}
    QByteArray(const std::string& s) : m_(s) {}
    QByteArray(std::string&& s) noexcept : m_(std::move(s)) {}

    size_t size() const noexcept { return m_.size(); }
    size_t length() const noexcept { return m_.size(); }
    bool isEmpty() const noexcept { return m_.empty(); }
    void reserve(size_t n) { m_.reserve(n); }

    void clear() { m_.clear(); }
    void assign(const uint8_t* data, size_t size) { m_.assign(reinterpret_cast<const char*>(data), size); }
    void append(const uint8_t* data, size_t size) { m_.append(reinterpret_cast<const char*>(data), size); }

    QByteArray toLower() const { QByteArray b = *this; for (char& c : b.m_) c = (char)std::tolower((unsigned char)c); return b; }
    QByteArray trimmed() const { return QString(*this).trimmed().toUtf8(); }
    bool contains(const char* s) const { return m_.find(s) != std::string::npos; }
    bool startsWith(const char* s) const { return m_.rfind(s, 0) == 0; }
    bool endsWith(const char* s) const { return m_.size() >= std::strlen(s) && m_.compare(m_.size() - std::strlen(s), std::strlen(s), s) == 0; }
    bool endsWith(const QByteArray& s) const { return endsWith(s.c_str()); }
    size_t indexOf(const char* s, size_t from = 0) const { return m_.find(s, from); }
    size_t indexOf(char ch, size_t from = 0) const { return m_.find(ch, from); }
    size_t lastIndexOf(const char* s, size_t from = std::string::npos) const { return m_.rfind(s, from); }

    QByteArray mid(size_t from, size_t len = std::string::npos) const {
        if (from >= m_.size()) return {};
        return len == std::string::npos ? QByteArray(m_.substr(from)) : QByteArray(m_.substr(from, len));
    }
    QByteArray sliced(size_t from, size_t len = std::string::npos) const { return mid(from, len); }
    QByteArray first(size_t n) const { return QByteArray(m_.substr(0, n)); }
    QByteArray last(size_t n) const { return m_.size() <= n ? *this : QByteArray(m_.substr(m_.size() - n)); }

    QByteArray operator+(const QByteArray& o) const { return QByteArray(m_ + o.m_); }
    QByteArray& operator+=(const QByteArray& o) { m_ += o.m_; return *this; }
    bool operator==(const QByteArray& o) const noexcept { return m_ == o.m_; }
    bool operator!=(const QByteArray& o) const noexcept { return m_ != o.m_; }

    void push_back(char c) { m_.push_back(c); }
    void append(const char* s) { m_.append(s ? s : ""); }
    void append(const QByteArray& s) { m_.append(s.m_); }
    void append(const QString& s) { m_ += s.toUtf8().m_; }
    void append(size_t n, char ch) { m_.append(n, ch); }

    const char* data() const noexcept { return m_.data(); }
    char* data() noexcept { return m_.data(); }
    char operator[](size_t i) const noexcept { return m_[i]; }
    const char* c_str() const noexcept { return m_.c_str(); }
    std::string const& str() const noexcept { return m_; }
    std::string& str() noexcept { return m_; }

    std::string toStdString() const { return m_; }
    static QByteArray fromLatin1(const char* s) { return s ? QByteArray(s) : QByteArray(); }
    static QByteArray fromUtf8(const char* s) { return s ? QByteArray(s) : QByteArray(); }
    static QByteArray fromNumber(uint64_t v, int base = 10) {
        std::string out;
        if (base == 10) out = std::to_string(v);
        else if (base == 16) { char buf[24]; std::snprintf(buf, sizeof(buf), "%llx", (unsigned long long)v); out = buf; }
        return out;
    }
    QString toHex() const {
        static const char* hexd = "0123456789abcdef";
        std::string out; out.reserve(m_.size() * 2);
        for (unsigned char c : m_) { out += hexd[c >> 4]; out += hexd[c & 0xF]; }
        return QString(out);
    }

private:
    std::string m_;
};

class QByteArrayView {
public:
    QByteArrayView() = default;
    QByteArrayView(const QByteArray& a) : m_(a.str()) {}
    QByteArrayView(const char* s) : m_(s ? s : "") {}
    QByteArrayView(const char* s, size_t n) : m_(s, n) {}
    QByteArrayView(std::string_view v) : m_(v) {}

    const char* data() const noexcept { return m_.data(); }
    size_t size() const noexcept { return m_.size(); }
    bool isEmpty() const noexcept { return m_.empty(); }
    std::string_view view() const noexcept { return m_; }
    const char* c_str() const noexcept { return m_.data(); }   // 可能不NUL结尾——仅作内部比较用

    bool operator==(std::string_view o) const noexcept { return m_ == o; }
    size_t indexOf(char ch, size_t from = 0) const { return m_.find(ch, from); }
    size_t indexOf(std::string_view s, size_t from = 0) const { return m_.find(s, from); }

private:
    std::string_view m_;
};

inline QByteArray QString::toUtf8() const { return QByteArray(m_); }
inline QByteArray QString::toLatin1() const { return QByteArray(m_); }

// ─── Qt 容器别名 ───
template <typename T> using QVector = std::vector<T>;
using QStringList = std::vector<QString>;
template <typename K, typename V> using QHash = std::unordered_map<K, V>;
template <typename T> using QSet = std::unordered_set<T>;
template <typename K, typename V> using QMap = std::map<K, V>;
template <typename T> using QList = std::vector<T>;

// ─── qMin/qMax/qBound ───
template <typename T> T qMin(const T& a, const T& b) { return a < b ? a : b; }
template <typename T> T qMax(const T& a, const T& b) { return a > b ? a : b; }
template <typename T> T qBound(const T& lo, const T& v, const T& hi) { return std::clamp(v, lo, hi); }

// ─── 小端/大端 读写 ───
template <typename T> T qFromLittleEndian(const T& src)
{
    T v = src;
#if defined(__BYTE_ORDER__) && defined(__ORDER_BIG_ENDIAN__) && __BYTE_ORDER__ == __ORDER_BIG_ENDIAN__
    if constexpr (sizeof(T) == 2) v = (T)__builtin_bswap16((uint16_t)v);
    else if constexpr (sizeof(T) == 4) v = (T)__builtin_bswap32((uint32_t)v);
    else if constexpr (sizeof(T) == 8) v = (T)__builtin_bswap64((uint64_t)v);
#endif
    return v;
}

template <typename T> T qFromLittleEndian(const void* p)
{
    T v;
    std::memcpy(&v, p, sizeof(T));
#if defined(__BYTE_ORDER__) && defined(__ORDER_BIG_ENDIAN__) && __BYTE_ORDER__ == __ORDER_BIG_ENDIAN__
    if constexpr (sizeof(T) == 2) v = (T)__builtin_bswap16((uint16_t)v);
    else if constexpr (sizeof(T) == 4) v = (T)__builtin_bswap32((uint32_t)v);
    else if constexpr (sizeof(T) == 8) v = (T)__builtin_bswap64((uint64_t)v);
#endif
    return v;
}

template <typename T> T qFromBigEndian(const void* p)
{
    T v;
    std::memcpy(&v, p, sizeof(T));
#if !defined(__BYTE_ORDER__) || __BYTE_ORDER__ != __ORDER_BIG_ENDIAN__
    if constexpr (sizeof(T) == 2) v = (T)__builtin_bswap16((uint16_t)v);
    else if constexpr (sizeof(T) == 4) v = (T)__builtin_bswap32((uint32_t)v);
    else if constexpr (sizeof(T) == 8) v = (T)__builtin_bswap64((uint64_t)v);
#endif
    return v;
}

template <typename T> T qToLittleEndian(const T& in)
{
    T v = in;
#if defined(__BYTE_ORDER__) && defined(__ORDER_BIG_ENDIAN__) && __BYTE_ORDER__ == __ORDER_BIG_ENDIAN__
    if constexpr (sizeof(T) == 2) v = (T)__builtin_bswap16((uint16_t)v);
    else if constexpr (sizeof(T) == 4) v = (T)__builtin_bswap32((uint32_t)v);
    else if constexpr (sizeof(T) == 8) v = (T)__builtin_bswap64((uint64_t)v);
#endif
    return v;
}

// ─── 杂项 ───
#define QStringLiteral(s) QString(s)
#define QByteArrayLiteral(s) QByteArray(s)
#define QLatin1Char(c) (c)
#define QLatin1String(s) QString(s)
#define qSkipEmptyParts 0
#define Qt_CaseInsensitive 1
#define Qt_SkipEmptyParts 0

enum SplitBehaviorFlags { SkipEmptyParts = 0, KeepEmptyParts = 1 };

struct QPair {
    int a = 0, b = 0;
    QPair() = default;
    QPair(int aa, int bb) : a(aa), b(bb) {}
};

} // namespace swt::edl

namespace std {
template <>
struct hash<swt::edl::QString> {
    size_t operator()(const swt::edl::QString& s) const noexcept {
        return hash<string>()(s.str());
    }
};
} // namespace std
