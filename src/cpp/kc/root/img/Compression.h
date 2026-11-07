#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  kc::root::Compression —— ramdisk 压缩格式（gzip / LZ4 legacy）
//
//  移植自 Y700Remote（cold v3.2.3，.NET）B\BH.cs 的 b()/c() 两个函数。
//  Android 的 init_boot ramdisk 常见两种压缩：
//    · gzip      —— 1F 8B 开头，用 zlib 直接解/压；
//    · LZ4 legacy —— 02 21 4C 18（小端 0x184C2102）开头，随后是若干
//                   「4 字节块长 + LZ4 block」；块长 0 结束。
//
//  为什么不用 liblz4：Y700Remote 的「压缩」只往 ramdisk 里**追加**文件，压缩端
//  只把整块当「全文字（literal-only）LZ4 块」编码 —— 不需要匹配查找、不需要
//  哈希表，20 行就能写完；解压端却必须实现完整 LZ4 block 解码（设备原厂
//  ramdisk 里会有回溯匹配）。自己实现可以完全对齐原工具、也不会多引一个依赖。
//
//  预算：解压/压缩都限制在 32 MiB（BH.cs 的 33554432），超限直接失败，
//  防止畸形镜像把内存吃干净。
// ─────────────────────────────────────────────────────────────────────────────

#include <QByteArray>
#include <QString>

namespace kc::root {

enum class RamdiskCompression {
    Unknown,
    Gzip,
    Lz4Legacy,
};

/// 按文件头判断压缩格式（看不懂返回 Unknown）。
RamdiskCompression detectRamdiskCompression(const QByteArray& data);

/// 解压 ramdisk 数据。失败时写 error；成功时输出为解压后的 cpio 字节。
bool decompressRamdisk(const QByteArray& compressed, QByteArray* out, QString* error);

/// gzip 压缩（BH.cs 的 GZipStream 同口径，.NET 默认 8 KiB 窗口 + 无文件名头）。
QByteArray compressGzip(const QByteArray& data);

/// LZ4 legacy 压缩（BH.cs 的 c()：每 8 MiB 一块，全 literal 编码）。
QByteArray compressLz4Legacy(const QByteArray& data);

} // namespace kc::root
