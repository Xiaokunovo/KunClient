// swt::edl 文件/目录兼容层（Qt-free）—— 每个源码调用口径的薄封装
#pragma once

#include "edl/qtcompat.h"

#include <fstream>
#include <sstream>
#include <filesystem>
#include <regex>
#include <chrono>

namespace swt::edl {

// ─── QElapsedTimer ───
class QElapsedTimer {
public:
    QElapsedTimer() { start(); }
    void start() { m_start = std::chrono::steady_clock::now(); }
    qint64 elapsed() const
    {
        return std::chrono::duration_cast<std::chrono::milliseconds>(
            std::chrono::steady_clock::now() - m_start).count();
    }
private:
    std::chrono::steady_clock::time_point m_start;
};

// ─── QIODevice 模式 / 基类 ───
class QIODevice {
public:
    enum OpenModeFlag { ReadOnly = 0x01, WriteOnly = 0x02, Append = 0x04, Truncate = 0x08 };

    virtual ~QIODevice() = default;
    virtual bool isReadable() const { return true; }
    virtual bool isWritable() const { return true; }
    virtual bool isOpen() const { return true; }
    virtual QByteArray readAll() { return {}; }
    virtual QByteArray read(qint64 maxSize) { (void)maxSize; return {}; }
    virtual qint64 write(const QByteArray& data) { return static_cast<qint64>(data.size()); }
    virtual qint64 write(const char* data, qint64 size) { return write(QByteArray(data, static_cast<size_t>(size))); }
    virtual QString errorString() const { return {}; }
};

// 内存读写器（备份分区内容进内存）
class QBuffer : public QIODevice {
public:
    explicit QBuffer(QByteArray* output) : m_out(output) { if (m_out) m_out->clear(); }

    bool open(QIODevice::OpenModeFlag /*mode*/) { return true; }
    qint64 write(const QByteArray& data) override { if (m_out) m_out->append(data); return static_cast<qint64>(data.size()); }

private:
    QByteArray* m_out = nullptr;
};

// ─── QFile ───
class QFile {
public:
    QFile() = default;
    explicit QFile(const QString& name) { setName(name); }
    explicit QFile(const std::string& name) { m_name = name; }
    explicit QFile(const char* name) { if (name) m_name = name; }

    void setName(const QString& name)
    {
        m_name = name.toStdString();
        std::error_code ec;
        m_exists = std::filesystem::exists(m_name, ec);
    }

    bool open(QIODevice::OpenModeFlag mode)
    {
        close();
        int flags = 0;
        if (mode & QIODevice::ReadOnly)  flags |= std::ios::in;
        if (mode & QIODevice::WriteOnly) flags |= std::ios::out | std::ios::trunc;
        if (mode & QIODevice::Append)    flags |= std::ios::app;
        if (mode & QIODevice::Truncate)  flags |= std::ios::trunc;
        m_stream.open(m_name.c_str(), static_cast<std::ios_base::openmode>(flags));
        return m_stream.is_open();
    }
    bool isOpen() const { return m_stream.is_open(); }
    bool exists() const { return m_exists; }
    static bool exists(const QString& path) { return std::filesystem::exists(path.toStdString()); }
    static bool exists(const char* path) { return path && std::filesystem::exists(path); }

    bool close() { if (m_stream.is_open()) m_stream.close(); return true; }

    QByteArray readAll()
    {
        if (!m_stream.is_open()) return {};
        std::ostringstream ss;
        ss << m_stream.rdbuf();
        std::string s = ss.str();
        return QByteArray(s.data(), s.size());
    }
    QByteArray read(qint64 maxSize)
    {
        if (!m_stream.is_open()) return {};
        if (maxSize <= 0) return {};
        std::string buf(static_cast<size_t>(maxSize), '\0');
        m_stream.read(buf.data(), maxSize);
        buf.resize(static_cast<size_t>(m_stream.gcount()));
        return QByteArray(buf.data(), buf.size());
    }
    bool seek(qint64 offset)
    {
        if (!m_stream.is_open()) return false;
        m_stream.clear();
        m_stream.seekg(offset, std::ios::beg);
        return !m_stream.fail();
    }
    qint64 pos() { return static_cast<qint64>(m_stream.tellg()); }
    qint64 size()
    {
        close();
        std::error_code ec;
        auto s = std::filesystem::file_size(m_name, ec);
        return ec ? 0 : static_cast<qint64>(s);
    }
    QString errorString() const { return QString(m_error.c_str()); }
    QString fileName() const { return QString(m_name); }

private:
    std::fstream m_stream;
    std::string m_name;
    std::string m_error;
    bool m_exists = false;
};

// ─── QSaveFile（原子写：tmp + rename）───
class QSaveFile {
public:
    explicit QSaveFile(const QString& finalName) { setName(finalName); }
    explicit QSaveFile(const std::string& finalName) { m_final = finalName; }

    void setName(const QString& finalName) { m_final = finalName.toStdString(); }

    bool open(QIODevice::OpenModeFlag mode)
    {
        m_tmp = m_final + ".tmp";
        m_file.setName(QString(m_tmp));
        return m_file.open(mode);
    }
    bool isOpen() const { return m_file.isOpen(); }
    QByteArray read(qint64 maxSize) { return m_file.read(maxSize); }
    QByteArray readAll() { return m_file.readAll(); }

    bool commit()
    {
        m_file.close();
        std::error_code ec;
        std::filesystem::rename(m_tmp, m_final, ec);
        return !ec;
    }
    void cancel() { m_file.close(); std::error_code ec; std::filesystem::remove(m_tmp, ec); }
    QString fileName() const { return QString(m_final); }

private:
    QFile m_file;
    std::string m_tmp;
    std::string m_final;
};

// ─── QStringList 工具的 add/append（QStringList = std::vector<QString>）───

// ─── QFileInfo ───
class QDir;   // 前置声明

class QFileInfo {
public:
    explicit QFileInfo(const QString& path) : m_path(path.toStdString()) {}
    explicit QFileInfo(const char* path) : m_path(path ? path : "") {}
    explicit QFileInfo(const std::string& path) : m_path(path) {}

    QString fileName() const { return QString(std::filesystem::path(m_path).filename().string()); }
    QString baseName() const { return completeBaseName(); }
    QString completeBaseName() const { return QString(std::filesystem::path(m_path).stem().string()); }
    QString suffix() const { return QString(std::filesystem::path(m_path).extension().string()).mid(1); }
    QString absoluteFilePath() const { return QString(std::filesystem::absolute(m_path).string()); }
    QString absolutePath() const { return QString(std::filesystem::absolute(std::filesystem::path(m_path).parent_path()).string()); }
    QString canonicalFilePath() const
    {
        std::error_code ec;
        auto c = std::filesystem::canonical(m_path, ec);
        return ec ? absoluteFilePath() : QString(c.string());
    }
    QString path() const { return QString(m_path); }
    QString absolutePathStr() const { return absolutePath(); }
    bool exists() const { return std::filesystem::exists(m_path); }
    bool isFile() const { return std::filesystem::is_regular_file(m_path); }
    bool isDir() const { return std::filesystem::is_directory(m_path); }
    bool isAbsolute() const { return std::filesystem::path(m_path).is_absolute(); }
    static bool exists(const QString& path) { return std::filesystem::exists(path.toStdString()); }
    static bool exists(const char* path) { return path && std::filesystem::exists(path); }

    qint64 size() const
    {
        std::error_code ec;
        auto s = std::filesystem::file_size(m_path, ec);
        return ec ? 0 : static_cast<qint64>(s);
    }
    QDir dir() const;   // 返回目录（定义下方）

private:
    std::string m_path;
};

// ─── QDir ───
class QDir {
public:
    QDir() = default;
    explicit QDir(const QString& path) : m_path(path.toStdString()) {}
    explicit QDir(const char* path) : m_path(path ? path : "") {}

    bool exists(const QString& path = {}) const
    {
        std::string p = path.isEmpty() ? m_path : path.toStdString();
        return std::filesystem::exists(p);
    }
    bool isAbsolute() const { return std::filesystem::path(m_path).is_absolute(); }
    QString absolutePath() const
    {
        std::error_code ec;
        auto a = std::filesystem::absolute(m_path, ec);
        return ec ? QString(m_path) : QString(a.string());
    }
    QString path() const { return QString(m_path); }
    QString dirName() const { return QString(std::filesystem::path(m_path).filename().string()); }
    QString filePath(const QString& name) const
    {
        return QString((std::filesystem::path(m_path) / name.toStdString()).string());
    }
    bool mkpath(const QString& path) const
    {
        std::error_code ec;
        std::filesystem::create_directories(path.toStdString(), ec);
        return !ec;
    }
    bool cdUp()
    {
        auto parent = std::filesystem::path(m_path).parent_path();
        m_path = parent.string();
        return !m_path.empty() && m_path != std::filesystem::path(m_path).parent_path();
    }
    static QString fromNativeSeparators(const QString& s)
    {
        std::string out = s.toStdString();
        std::replace(out.begin(), out.end(), '\\', '/');
        return out;
    }
    static QString toNativeSeparators(const QString& s) { return fromNativeSeparators(s); }
    static QString cleanPath(const QString& path)
    {
        std::string s = path.toStdString();
        for (char& c : s) if (c == '\\') c = '/';
        std::vector<std::string> parts;
        size_t i = 0, n = s.size();
        while (i < n) {
            size_t slash = s.find('/', i);
            if (slash == std::string::npos) slash = n;
            std::string seg = s.substr(i, slash - i);
            if (seg.empty() || seg == ".") { i = slash + 1; continue; }
            if (seg == "..") { if (!parts.empty()) parts.pop_back(); i = slash + 1; continue; }
            parts.push_back(seg);
            i = slash + 1;
        }
        std::string out;
        bool leading = !s.empty() && s[0] == '/';
        for (size_t idx = 0; idx < parts.size(); ++idx) {
            if (idx) out += '/';
            out += parts[idx];
        }
        if (leading) out = "/" + out;
        if (out.empty()) out = leading ? "/" : "";
        return out;
    }

    QStringList entryInfoList(const QStringList& nameFilters, int filter, int /*sort*/)
    {
        QStringList result;
        std::error_code ec;
        if (!std::filesystem::exists(m_path, ec)) return result;
        for (auto& it : std::filesystem::directory_iterator(m_path)) {
            bool wantFiles = (filter & 0x0001) != 0;
            bool wantDirs  = (filter & 0x0002) != 0;
            bool isDir = it.is_directory();
            if (wantFiles && isDir) continue;
            if (wantDirs && !isDir) continue;
            if (!wantFiles && !wantDirs) continue;
            std::string name = it.path().filename().string();
            if (!matchAny(name, nameFilters)) continue;
            result.push_back(QString(it.path().string()));
        }
        std::sort(result.begin(), result.end());
        return result;
    }

private:
    static bool matchAny(const std::string& name, const std::vector<QString>& filters)
    {
        if (filters.empty()) return true;
        for (const QString& f : filters) {
            std::string pat = f.toStdString();
            std::string rx;
            rx.reserve(pat.size() * 2);
            for (char c : pat) {
                switch (c) {
                case '*': rx += ".*"; break;
                case '?': rx += "."; break;
                case '.': rx += "\\."; break;
                default: rx += c;
                }
            }
            try {
                std::regex re(rx, std::regex::icase);
                if (std::regex_match(name, re)) return true;
            } catch (const std::regex_error&) { }
        }
        return false;
    }

    std::string m_path;
};

// QFileInfo::dir() 完整类型后才能定义
inline QDir QFileInfo::dir() const
{
    return QDir(std::filesystem::path(m_path).parent_path().string());
}

// ─── QDirIterator ───
class QDirIterator {
public:
    enum IteratorFlag { NoIteratorFlags = 0, Subdirectories = 0x2 };

    QDirIterator(const QString& path, const QStringList& nameFilters, unsigned filter, IteratorFlag flags)
        : m_files(allFilesUnder(path, nameFilters, flags == Subdirectories)) { (void)filter; }

    QDirIterator(const QString& path, unsigned filter, IteratorFlag flags)
        : QDirIterator(path, QStringList{}, filter, flags) {}

    bool hasNext() const { return m_index < m_files.size(); }
    QString next() { return m_files.at(m_index++); }
    QFileInfo fileInfo() const { return QFileInfo(m_files.at(m_index - 1)); }

private:
    static QStringList allFilesUnder(const QString& root, const QStringList& filters, bool recurse)
    {
        QStringList result;
        std::error_code ec;
        if (!std::filesystem::exists(root.toStdString(), ec)) return result;
        std::vector<std::filesystem::directory_entry> collected;
        if (recurse)
            collected.insert(collected.end(),
                std::filesystem::recursive_directory_iterator(root.toStdString(), ec),
                std::filesystem::recursive_directory_iterator());
        else
            std::for_each(std::filesystem::directory_iterator(root.toStdString(), ec),
                          std::filesystem::directory_iterator(),
                          [&](const std::filesystem::directory_entry& e) { collected.push_back(e); });
        for (const auto& entry : collected) {
            if (!entry.is_regular_file()) continue;
            std::string name = entry.path().filename().string();
            bool match = filters.empty();
            for (const QString& f : filters) {
                std::string pat = f.toStdString();
                std::string rx;
                for (char c : pat) {
                    switch (c) {
                    case '*': rx += ".*"; break;
                    case '?': rx += "."; break;
                    case '.': rx += "\\."; break;
                    default: rx += c; }
                }
                try { std::regex re(rx, std::regex::icase); if (std::regex_match(name, re)) { match = true; break; } }
                catch (const std::regex_error&) { }
            }
            if (match) result.push_back(QString(entry.path().string()));
        }
        std::sort(result.begin(), result.end());
        return result;
    }

    QStringList m_files;
    size_t m_index = 0;
};

} // namespace swt::edl
