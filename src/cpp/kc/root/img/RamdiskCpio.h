#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  kc::root::RamdiskCpio —— Android ramdisk 的 CPIO newc 解析/重建
//
//  移植自 Y700Remote（cold v3.2.3，.NET）B\BH.cs 的 C()（解析）与 A()（重建）。
//  格式："070701" + 13 个 8 位十六进制字段 + 文件名（含结尾 NUL）+ 4 字节对齐
//        数据 + 4 字节对齐；最后一条 `TRAILER!!!`，整体补零到 512 字节。
//
//  字段顺序（fields[0..12]，全部按十六进制解析为 int）：
//    0 ino, 1 mode, 2 uid, 3 gid, 4 nlink, 5 mtime, 6 filesize,
//    7 devmajor, 8 devminor, 9 rdevmajor, 10 rdevminor, 11 namesize, 12 check
//
//  🔴 与 Bluebox/magiskboot 不同，这里**保留原始 13 字段**再重写 filesize/namesize，
//     而不是重新造 mode/uid —— 原厂 ramdisk 的属主要是错了，init 可能拒绝启动。
// ─────────────────────────────────────────────────────────────────────────────

#include <QByteArray>
#include <QString>
#include <QVector>

namespace kc::root {

struct CpioEntry {
    /// 13 个 newc 头字段（int 原始值）。filesize / namesize 在重建时会被覆盖。
    QVector<qint32> fields;
    QString name;
    QByteArray data;

    bool isTrailer() const { return name == QStringLiteral("TRAILER!!!"); }
};

/// 解析 newc cpio。要求以 "070701" 开头（条目之间允许零填充）、以 TRAILER!!! 结束；
/// 路径不允许以 '/' 开头、不允许路径段为 ".."。
/// 返回 false 时写 error，out 内容未定义。
bool parseNewcCpio(const QByteArray& cpio, QVector<CpioEntry>* out, QString* error);

/// 重建 newc cpio（补零到 512 字节对齐）。
QByteArray buildNewcCpio(const QVector<CpioEntry>& entries);

} // namespace kc::root
