#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  MtkUsbTransport — LibUsb 直连实现（SerialTransport 的**并列**通道）
//
//  为什么不走 COM 口：Windows 下 MTK 的 BROM / DA 都可能经 usbser 呈现为 COMx，
//  再被 QSerialPort 转发一次。那条路有两个固有损耗：
//    · 波特率是**假的**（USB 批量端点没有波特率，921600/115200 只是驱动侧节流），
//      实测吞吐被压在几十 KB/s，而 bulk 端点本身能跑到几 MB/s；
//    · usbser 会给 ZLP / 短包补字节，读回的**包边界**与设备真实发送的对不上。
//  本类直接用 libusb 对设备的 bulk 端点读写，跳过 usbser：
//      open() → 按 (VID,PID,bus,portPath) 找到设备 → claim 接口 →
//      按描述符里的 bulk IN/OUT 端点收发。
//
//  🔴 与 SerialTransport 的差异（用之前必须知道）：
//    · **免驱动假设**：需要设备绑 WinUSB / libusbK / libusb0 驱动。本类**不负责装驱动**，
//      也**不会**尝试替换已绑定的 usbser（那是改系统设备栈，不该由刷机工具偷偷做）。
//      没绑驱动时 open() 明确失败（含人话原因），由调用方决定是否回退。
//    · maxWritePacket() 取 EP 的 wMaxPacketSize（真值，通常 512/1024），比串口的
//      0x400 回退值准 → BROM 的 uploadData 分块与参考实现 mtkclient 一致。
//    · 读写都是**同步 bulk transfer + 超时**，语义与 ITransport 契约一致：
//      write 自旋到写完，readExact 尽力读满、超时返回已读部分（不抛异常、不判错）。
//    · clear() = 把 IN 端点上残留的字节读掉丢掉（等价 QSerialPort::clear(Input)）。
//    · 空包 write：USB 下每次 write 本身已是一次完整传输，没有串口那种"缓冲里还压着
//      字节"的语义；仍按 mtkclient 口径发一次 0 长度 bulk 传输当窗口边界，后端不接受
//      ZLP 时**不算失败**（这条边界在 USB 上是可有可无的）。
//
//  ── 需要什么驱动 ────────────────────────────────────────────────────────────
//    · WinUSB（推荐，Windows 10+ 自带 winusb.sys）：用 Zadig 之类的工具给
//      "MTK USB Port" / BROM 设备装 WinUSB；
//    · libusbK / libusb-win32：同样可被 libusb 打开。
//    装了驱动之后这个 COM 口通常会**消失**（同一个接口只能绑一个驱动），
//    所以本通道与 COM 口是互斥的，不是叠加的。
//
//  ── 怎么判断当前走的是哪条通道 ──────────────────────────────────────────────
//    ① 日志：MtkDeviceSession 在连接成功后会打一行（info 级）
//         · "MTK 通道：LibUsb 直连 BUS 3 端口 2（bulk EP OUT 0x01 / IN 0x81，包长 512B）"
//         · "MTK 通道：COM7（usbser，115200 8N1）"
//       回退时另有一行 "LibUsb 直连不可用（原因）→ 已回退到 COM 口 COM7"。
//    ② 代码：MtkDeviceSession::usingUsb() / channelName()。
//
//  ── 回退条件（回退是**默认且不可见**的行为）───────────────────────────────────
//    MtkDeviceSession::openBrom() 在 preferUsb=true（默认）时先试本类，
//    下列任一情况**都会**静默回退到 SerialTransport，只在日志里说一句：
//      · 本构建没编进 libusb（CMake 没找到 usb-1.0，见 KC_MTK_USB）；
//      · 枚举不到 MTK 设备（Windows 侧只有 usbser 绑定，libusb 看不到）；
//      · libusb_open 失败（驱动不是 WinUSB/libusbK，最常见）；
//      · claim 接口失败（被其它进程占用）；
//      · 描述符里没有 bulk IN/OUT 端点；
//      · USB 通道已打开但 BROM 握手没成功（换回串口再试一次，绝不直接判死）。
//    🔴 一句话：**libusb 的任何失败都不允许让一台以前能连的设备连不上。**
// ─────────────────────────────────────────────────────────────────────────────

#include "kc/mtk/MtkTransport.h"

#include <QString>

#include <cstdint>

namespace kc::mtk {

class UsbTransport : public ITransport {
public:
    /// busNumber / portPath 取自 scanMtkUsbTargets()（见 MtkDevice.h）。
    /// portPath 是「离根集线器逐级端口号」的打包值，仅用于定位同一台设备，
    /// 不参与协议；传 0 表示"不在乎拓扑，按 VID/PID 认第一台"。
    UsbTransport(quint16 vid, quint16 pid, int busNumber, int portPath = 0);
    ~UsbTransport() override;

    /// 打开设备并 claim 接口。失败返回 false，原因见 lastError()（人话+libusb 错误名）。
    /// 🔴 失败**不是**错误路径 —— 调用方按契约回退到 SerialTransport。
    bool open();
    void close();

    // ── ITransport ─────────────────────────────────────────────────────────
    bool write(const QByteArray& data) override;
    QByteArray readExact(int bytes, int timeoutMs) override;
    bool isOpen() const override;
    QString lastError() const override;
    /// EP OUT 的 wMaxPacketSize（真值）；取不到时回退 kBromFallbackMaxPacket。
    int maxWritePacket() const override;
    void clear() override;

    // ── 诊断（日志 / 排障用）────────────────────────────────────────────────
    /// 例："bulk EP OUT 0x01 / IN 0x81，包长 512B"
    QString endpointSummary() const;
    uint8_t outEndpoint() const;
    uint8_t inEndpoint() const;

    /// 本构建是否**真的**编进了 libusb（CMake 找到 usb-1.0 且 KC_MTK_USB=1）。
    /// 为 false 时 open() 恒失败、且不会产生任何外部依赖 —— 这是"没装 libusb 的
    /// 机器也能编过"的实现方式，不是缺陷。
    static bool compiled();

    quint16 vid() const { return m_vid; }
    quint16 pid() const { return m_pid; }

private:
    struct Private;  // 隐藏 libusb 类型，头文件不引 libusb.h
    Private* d = nullptr;

    quint16 m_vid = 0;
    quint16 m_pid = 0;
    int m_busNumber = 0;
    int m_portPath = 0;
    QString m_lastError;
};

} // namespace kc::mtk
