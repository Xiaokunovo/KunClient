#pragma once

#include <QByteArray>
#include <QString>
#include <QStringList>

// ─────────────────────────────────────────────────────────────────────────────
//  极简 ZIP 解压器（method 0 = stored / method 8 = deflate）
//
//  为什么自己写：平台工具包（tools.zip，5.12 MB / 4 个条目）需要解压，而项目
//  已有的 ZipWriter 只写不读；引入 QuaZip / miniz 会多一个第三方依赖，单文件产物
//  的体积是硬指标。zlib 本来就已经链进来（Y700 ramdisk 的 gzip 走同一套），
//  deflate 直接复用，等于零新增依赖。
//
//  与 ZipWriter 的分工：ZipWriter 只写「存储」用于诊断包；这里只读，支持 store 与
//  deflate 两种 method（tools.zip 是 deflate）。
//
//  几个刻意的取舍：
//  - **只认中央目录**，不扫本地头：中央目录是权威索引，本地头可能被截断/伪造。
//  - **拒绝 ZIP64**（条目数 > 65535 或单条目 > 4 GiB）：平台工具包远达不到，
//    宁可明确报错也不产出半截文件。
//  - **路径安全**：条目名里出现绝对路径、盘符、`..` 一律拒绝（防 zip-slip）。
//  - 纯逻辑、无 IO 副作用（除写文件的 extractTo），可直接单测。
// ─────────────────────────────────────────────────────────────────────────────

namespace kc::tools {

/// 中央目录里的一个条目。
struct ZipEntry
{
    QString name;      ///< 条目名（UTF-8 解码；`/` 分隔）
    quint32 crc = 0;   ///< 原始数据的 CRC-32
    qint64 compressedSize = 0;
    qint64 uncompressedSize = 0;
    quint16 method = 0;   ///< 0 = stored，8 = deflate
    quint32 localHeaderOffset = 0;
};

class ZipReader
{
public:
    /// 解析中央目录。失败返回 false 并填 *error（中文，可直接展示）。
    bool open(const QByteArray& zipBytes, QString* error = nullptr);

    /// 条目清单（顺序同中央目录）。
    const QVector<ZipEntry>& entries() const { return m_entries; }

    /// 按名字查条目；找不到返回 nullptr。
    const ZipEntry* find(const QString& name) const;

    /// 解出单个条目的原始字节。失败返回空 + *error。
    bool read(const ZipEntry& entry, QByteArray* out, QString* error = nullptr) const;

    /// 解出指定名字的条目（便捷版）。
    bool readFile(const QString& name, QByteArray* out, QString* error = nullptr) const;

    /// 解压到目录。只解名字命中的条目（names 为空 = 全解）；父目录自动创建。
    /// 返回成功写出的文件数；失败返回 -1 并填 *error。
    int extractTo(const QString& destDir, const QStringList& names = QStringList(),
                  QString* error = nullptr) const;

    /// 条目名安全性校验：拒绝绝对路径 / 盘符 / `..` / 控制字符。
    static bool isSafeName(const QString& name, QString* error = nullptr);

    /// CRC-32（IEEE 802.3，与 ZipWriter::crc32 同口径）。
    static quint32 crc32(const QByteArray& data);

private:
    QByteArray m_bytes;
    QVector<ZipEntry> m_entries;
};

} // namespace kc::tools
