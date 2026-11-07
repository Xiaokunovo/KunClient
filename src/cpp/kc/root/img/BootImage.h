#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  kc::root::BootImage —— Android boot / init_boot 镜像与 AVB footer
//
//  移植自 Y700Remote（cold v3.2.3，.NET）B\BH.cs：
//    · A(byte[])        —— 从镜像尾部 AVB footer 取出 vbmeta；
//    · a(byte[])        —— 取出「原始镜像」部分（footer.original_image_size）；
//    · B(byte[]) / D(byte[]) —— 解析 boot header v3/v4，取出 kernel / ramdisk；
//    · A(P_0,P_1,P_2,out)  —— 把新 ramdisk 组装成带 vbmeta+footer 的镜像（四代用）。
//
//  AVB footer（镜像最后 64 字节，**大端**：avbtool footer_format=">4sIIQQQ28s"）：
//    0  magic "AVBf"
//    4  version_major (u32 BE)
//    8  version_minor (u32 BE)
//    12 original_image_size (u64 BE, = len-52)
//    20 vbmeta_offset (u64 BE, = len-44)
//    28 vbmeta_size (u64 BE, = len-36)
//    36 reserved[28]
//
//  boot header（"ANDROID!"）：
//    0   magic[8]
//    8   kernel_size (u32)
//    12  ramdisk_size (u32)
//    16  os_version (u32)
//    20  header_size (u32)
//    24  reserved[4] (u32 x4)
//    40  header_version (u32)
//    44  cmdline[1536]
//    1580 signature_size (u32，仅 v4)
//  实际数据从 4096（page size）开始：kernel 在前、ramdisk 在后。
//  init_boot 的特征：header_version==4、kernel_size==0（ramdisk 从 4096 起）。
// ─────────────────────────────────────────────────────────────────────────────

#include <QByteArray>
#include <QString>

namespace kc::root {

struct AvbFooter {
    bool present = false;
    quint32 versionMajor = 0;
    quint32 versionMinor = 0;
    quint64 originalImageSize = 0;
    quint64 vbmetaOffset = 0;
    quint64 vbmetaSize = 0;
};

struct BootImageInfo {
    quint32 headerVersion = 0;
    quint32 kernelSize = 0;
    quint32 ramdiskSize = 0;
    quint32 signatureSize = 0;
    quint32 pageSize = 4096;
    bool valid = false;
    /// init_boot：header v4 且 kernel_size == 0（BH.cs D() 的准入条件）。
    bool isInitBoot() const { return valid && headerVersion == 4 && kernelSize == 0; }
};

/// 镜像尾部是否带 AVB footer（长度 >= 64 且最后 64 字节以 "AVBf" 开头）。
bool hasAvbFooter(const QByteArray& image);

/// 解析 AVB footer。缺 footer / 字段越界返回 false 并写 error。
bool readAvbFooter(const QByteArray& image, AvbFooter* out, QString* error);

/// 取出 footer 中的 vbmeta 字节（BH.cs A(byte[])）。失败返回空并写 error。
QByteArray extractVbmeta(const QByteArray& image, QString* error);

/// 取出 footer.original_image_size 指定的原始镜像部分（BH.cs a(byte[])）。
/// 无 footer 或越界返回 false。
bool stripAvbFooter(const QByteArray& image, QByteArray* original, QString* error);

/// 生成 64 字节 AVB footer（四代重组镜像时替换尾部）。
QByteArray buildAvbFooter(quint64 originalImageSize, quint64 vbmetaOffset, quint64 vbmetaSize);

/// 解析 boot header（v3/v4）。格式不支持返回 false 并写 error。
bool parseBootImageHeader(const QByteArray& image, BootImageInfo* out, QString* error);

/// 取 kernel 字节（header.kernelSize）。越界返回空。
QByteArray bootImageKernel(const QByteArray& image, const BootImageInfo& info);

/// 取 **压缩态** ramdisk 字节（header.ramdiskSize）。越界返回空。
QByteArray bootImageRamdiskCompressed(const QByteArray& image, const BootImageInfo& info);

/// 五代/无极：把原始 init_boot 重建成「未签名」镜像 ——
///   · 保留原 header（4096 字节），只改 ramdisk_size；清空 v4 的 signature_size；
///   · 头部之后放新压缩 ramdisk，其余补零到与原始镜像**等长**；
///   · 要求 rawImage.size() <= original.size() - 8192（BH.cs 的容量预算）。
/// 无 AVB footer 也接受（设备原厂 init_boot 可能已被改过）。
bool assembleUnsignedInitBoot(const QByteArray& originalImage, const QByteArray& rawImage,
                              QByteArray* out, QString* error);

/// 四代：把「header + 新 ramdisk」的原始镜像补零到 4096 对齐（Bh.A(P_0,P_1,P_2,out) 的 P_3）。
QByteArray padToPage(const QByteArray& image, quint32 pageSize = 4096);

/// 四代：把「4096 对齐后的原始镜像 + 新 vbmeta」组装成带 footer 的完整镜像。
///   · totalSize 必须是分区镜像的原始长度（= 原镜像长度）；
///   · 要求 paddedImage.size() + vbmeta.size() <= totalSize - 4096；
///   · footer 的 original_image_size / vbmeta_offset / vbmeta_size 一并更新。
bool assembleAvbImage(const QByteArray& originalImage, const QByteArray& paddedImage,
                      const QByteArray& vbmeta, int pageSize, QByteArray* out, QString* error);

} // namespace kc::root
