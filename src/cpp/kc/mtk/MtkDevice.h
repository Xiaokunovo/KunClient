#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  MtkDevice — MTK 设备发现（纯查询，无阻塞 IO）
//
//  设备识别（口径与上游一致）：
//    · VID 固定 0x0E8D（MediaTek）；
//    · PID 区分阶段：BROM（0x0003 及变体）/ 0x2000=Preloader / 0x2001=DA；
//    · 经 usbser 驱动呈现为 COM 口（友好名常见 "MTK USB Port (COMxx)"）。
//    枚举走 SetupAPI 的 Ports 类 + cfgmgr32 查父设备硬件 ID（不依赖 devguid.h，
//    GUID 按公开值本地定义）。
//
//  🔴 2026-11-04 新增**并列**的 LibUsb 侧枚举（scanMtkUsbTargets / findMtkUsbTarget）：
//    同一个设备在两种驱动绑定下会出现在**其中一条**链路上 ——
//      · 绑 usbser   → SetupAPI 看得到 COM 口，libusb 打不开（被驱动占住）；
//      · 绑 WinUSB/libusbK → libusb 能直接 bulk 读写，但**没有 COM 口**。
//    所以两条枚举是互补关系，谁都不能替掉谁。SetupAPI 那条（scanMtkDevices）
//    是兼容性基准：它在绝大多数机器上是唯一能用的那条，行为不做任何改动。
//
//  BROM / XFlash 会话在 MtkBrom.h、MtkXflash.h；整机编排在 MtkDeviceSession.h。
// ─────────────────────────────────────────────────────────────────────────────

#include "kc/mtk/MtkTypes.h"

#include <QString>
#include <QVector>

#include <cstdint>

namespace kc::mtk {

/// 一个在线 MTK 设备（按阶段归类）。
struct MtkUsbDevice {
    DeviceStage stage = DeviceStage::Disconnected;
    uint16_t vid = 0;
    uint16_t pid = 0;
    QString comPort;    // 关联 COM 口（无驱动 / 无端口时为空）
    QString devicePath; // 设备实例 ID（诊断用）
};

/// 枚举当前在线的 MTK 设备（纯查询，无阻塞 IO）。
QVector<MtkUsbDevice> scanMtkDevices();

/// LibUsb 侧的一个候选设备（只有 USB 拓扑信息，没有 COM 口概念）。
struct MtkUsbTarget {
    DeviceStage stage = DeviceStage::Disconnected;
    uint16_t vid = 0;
    uint16_t pid = 0;
    int busNumber = 0;
    /// 折叠后的端口路径（离根集线器逐级端口号，每级 4 bit）。
    /// 只用于区分「同 VID/PID 插了两台」，与 UsbTransport 的构造参数同口径。
    int portPath = 0;
    QString topoLabel;  // 诊断用，例："BUS 3 端口 2"
};

/// LibUsb 侧枚举：返回 libusb **能看到**的 MTK 设备（不论是否绑了 WinUSB 驱动）。
/// 与 scanMtkDevices() 互补：那个走 SetupAPI 拿 COM 口，这个拿 USB 拓扑地址。
/// 失败 / 本构建没编 libusb 时返回空 —— 调用方按「USB 不可用」处理即可，
/// **不要**把它当成错误（回退到 COM 口是正常路径）。
QVector<MtkUsbTarget> scanMtkUsbTargets();

/// 在 LibUsb 侧挑一个可用设备，筛选口径与 findMtkDevice() 完全一致
/// （atLeast == Disconnected 时只在 BROM 侧 BROM/Preloader 里挑，跳过 Da）。
bool findMtkUsbTarget(DeviceStage atLeast, MtkUsbTarget* out);


/// 在扫描结果里挑一个可用设备。
///   atLeast = Disconnected → **BROM 侧**不限具体阶段：只在 BROM(0x0003) 与
///                            Preloader(0x2000) 之间挑，**跳过 Da(0x2001)**；
///   atLeast = Preloader / Da → 要求设备阶段 >= atLeast（枚举序：
///                            Brom < Preloader < Da，即 Da 最"高"）。
///   多候选时优先有 COM 口，其次阶段更高（BROM 侧口径下 BROM 优先于 Preloader）。
///   找不到返回 false。
///
/// 🔴 为什么 Disconnected 要特殊对待（2026-11-03 缺陷 ③）：
///   本函数的"可用"只有一个含义 —— **还能做 BROM 握手**。而 Da(0x2001) 阶段的
///   设备已经不在 BROM 了：对它做 BROM 握手必然失败（PID 也不对、协议也不对）。
///   旧实现把 Disconnected 当成"阶段不限"直接套 `stage >= atLeast`（= 0），
///   过滤形同虚设 → 一台停在上次会话 DA 里的设备会被挑中，随即握手失败。
///   这就是"不拔线、不重新上电，点第二次『连接设备』就再也连不上"的根因。
///   所以 Disconnected 走 BROM 侧口径；真正的 atLeast 值语义保持不变。
bool findMtkDevice(DeviceStage atLeast, MtkUsbDevice* out);

} // namespace kc::mtk
