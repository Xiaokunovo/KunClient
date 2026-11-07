#include "kc/mtk/MtkDevice.h"

#include <QRegularExpression>

#include <windows.h>
#include <setupapi.h>
#include <cfgmgr32.h>

#ifndef KC_MTK_USB
#define KC_MTK_USB 0
#endif

#if KC_MTK_USB
#include <libusb.h>
#endif

namespace kc::mtk {
namespace {

// 本地定义 GUID（避免依赖 devguid.h / initguid.h，这两个头在 MinGW 下不全）。
//   GUID_DEVCLASS_PORTS = {4D36E978-E325-11CE-BFC1-08002BE10318}
//   GUID_DEVINTERFACE_USB_DEVICE = {A5DCBF10-6530-11D2-901F-00C04FB951ED}
const GUID kGuidPorts = { 0x4D36E978, 0xE325, 0x11CE,
                          { 0xBF, 0xC1, 0x08, 0x00, 0x2B, 0xE1, 0x03, 0x18 } };

constexpr int kHwIdBufferChars = 1024;

/// 在 REG_MULTI_SZ 缓冲里找 "VID_0E8D&PID_xxxx"（大小写不敏感）。
/// 命中返回 true 并输出 vid/pid；pid=0 表示只认出了厂商。
bool findVidPid(const QVector<wchar_t>& multiSz, uint16_t* vid, uint16_t* pid)
{
    const QString text = QString::fromWCharArray(multiSz.constData()).toUpper();
    const int idx = text.indexOf(QStringLiteral("VID_0E8D&PID_"));
    if (idx < 0) return false;
    if (vid) *vid = kVidMtk;
    if (pid) {
        const QString hex = text.mid(idx + 13, 4);
        bool ok = false;
        const int value = hex.toInt(&ok, 16);
        *pid = ok ? static_cast<uint16_t>(value) : 0;
    }
    return true;
}

/// 读设备实例的 REG_MULTI_SZ 硬件 ID。
QVector<wchar_t> readHardwareIds(HDEVINFO infoSet, SP_DEVINFO_DATA* devInfo)
{
    QVector<wchar_t> buffer(kHwIdBufferChars, 0);
    DWORD got = 0;
    if (!SetupDiGetDeviceRegistryPropertyW(infoSet, devInfo, SPDRP_HARDWAREID, nullptr,
                                           reinterpret_cast<PBYTE>(buffer.data()),
                                           static_cast<DWORD>(buffer.size()) * sizeof(wchar_t),
                                           &got)
        || got < 2) {
        return {};
    }
    // 双 null 结尾保护
    if (buffer.back() != 0) buffer.append(0);
    return buffer;
}

/// 从友好名里抠 COM 口号："MTK USB Port (COM7)" → "COM7"。
QString comPortFromFriendlyName(const QString& friendly)
{
    static const QRegularExpression re(QStringLiteral("\\bCOM\\d+\\b"),
                                       QRegularExpression::CaseInsensitiveOption);
    const auto m = re.match(friendly);
    return m.hasMatch() ? m.captured(0).toUpper() : QString();
}

DeviceStage stageFromPid(uint16_t pid)
{
    switch (pid) {
    case kPidBrom:      return DeviceStage::Brom;
    case kPidPreloader: return DeviceStage::Preloader;
    case kPidDa:        return DeviceStage::Da;
    default:            return DeviceStage::Disconnected;
    }
}

#if KC_MTK_USB
/// BROM 阶段的 PID 集合（0x0003 + isBromPid() 里的那几个变体）都算 Brom。
/// 只在 LibUsb 枚举里用（SetupAPI 那条维持原口径不变，避免行为漂移）。
DeviceStage stageFromPidExtended(uint16_t pid)
{
    if (isBromPid(pid)) return DeviceStage::Brom;
    return stageFromPid(pid);
}

/// 与 UsbTransport 内部的 foldPortPath 同口径（每级端口号 4 bit）。
/// 两处各算一遍是为了不让 MtkDevice 依赖 UsbTransport 的实现细节 ——
/// 但**必须**同口径，否则枚举到的地址拿去过 open() 会对不上。
int foldPortPathLibusb(libusb_device* dev)
{
    uint8_t ports[8] = {};
    const int depth = libusb_get_port_numbers(dev, ports, static_cast<int>(sizeof(ports)));
    if (depth <= 0) return libusb_get_port_number(dev) & 0x0F;
    int path = 0;
    const int use = depth > 7 ? 7 : depth;
    for (int i = 0; i < use; ++i) {
        path = (path << 4) | (ports[i] > 15 ? 15 : ports[i]);
    }
    return path;
}
#endif

} // namespace

QVector<MtkUsbDevice> scanMtkDevices()
{
    QVector<MtkUsbDevice> result;

    HDEVINFO infoSet = SetupDiGetClassDevsW(&kGuidPorts, nullptr, nullptr, DIGCF_PRESENT);
    if (infoSet == INVALID_HANDLE_VALUE) return result;

    SP_DEVINFO_DATA devInfo{};
    devInfo.cbSize = sizeof(devInfo);

    for (DWORD index = 0; SetupDiEnumDeviceInfo(infoSet, index, &devInfo); ++index) {
        MtkUsbDevice device;

        // ① 端口设备自身的硬件 ID（有的驱动直接写 USB 硬件 ID）
        uint16_t vid = 0;
        uint16_t pid = 0;
        const QVector<wchar_t> ownIds = readHardwareIds(infoSet, &devInfo);
        if (!findVidPid(ownIds, &vid, &pid) || vid != kVidMtk) {
            // ② 查父设备（usbser 端口的父就是 USB 设备本身）
            DEVINST parent = 0;
            if (CM_Get_Parent(&parent, devInfo.DevInst, 0) != CR_SUCCESS) continue;
            QVector<wchar_t> parentIds(kHwIdBufferChars, 0);
            // 签名（cfgmgr32.h）：(DEVINST, ULONG, PULONG pulRegDataType, PVOID Buffer,
            //                       PULONG pulLength, ULONG ulFlags)
            // 第 5 参是**入出**长度指针，第 6 参是 flags —— 原写法把长度值当指针传、
            // 把 &size 当 flags 传，两者对调导致编译失败。
            ULONG length = static_cast<ULONG>(parentIds.size()) * sizeof(wchar_t);
            if (CM_Get_DevNode_Registry_PropertyW(parent, CM_DRP_HARDWAREID, nullptr,
                                                  parentIds.data(), &length, 0)
                    != CR_SUCCESS
                || length < 2) {
                continue;
            }
            if (!findVidPid(parentIds, &vid, &pid) || vid != kVidMtk) continue;
        }

        const DeviceStage stage = stageFromPid(pid);
        if (stage == DeviceStage::Disconnected) continue;

        // 友好名拿 COM 口号（无端口/无驱动时留空，UI 明示）
        wchar_t friendly[512] = {};
        if (SetupDiGetDeviceRegistryPropertyW(infoSet, &devInfo, SPDRP_FRIENDLYNAME, nullptr,
                                              reinterpret_cast<PBYTE>(friendly), sizeof(friendly),
                                              nullptr)) {
            device.comPort = comPortFromFriendlyName(QString::fromWCharArray(friendly));
        }

        device.stage = stage;
        device.vid = vid;
        device.pid = pid;
        wchar_t instanceId[512] = {};
        if (CM_Get_Device_IDW(devInfo.DevInst, instanceId, 512, 0) == CR_SUCCESS) {
            device.devicePath = QString::fromWCharArray(instanceId);
        }
        result.append(device);
    }

    SetupDiDestroyDeviceInfoList(infoSet);
    return result;
}

bool findMtkDevice(DeviceStage atLeast, MtkUsbDevice* out)
{
    const QVector<MtkUsbDevice> devices = scanMtkDevices();

    // 🔴 atLeast == Disconnected 是"随便给我一个能连的设备"的意思，但"能连"在本
    //    模块里只有一个含义：**设备还能做 BROM 握手**。它不等于"阶段最高的那个"。
    //    旧实现直接套用 `stage >= atLeast`（Disconnected 的数值是 0）→ 过滤形同
    //    虚设，一台已经跑在 DA（PID 0x2001）上的设备会被选中，然后拿去做 BROM
    //    握手 —— 必失败。这就是"不拔线点第二次连接设备就再也连不上"的根因：
    //    上一次连接已经把设备引导进 DA，UI 重新扫描时又把那台 DA 设备挑了出来。
    //    因此这个特殊口径下只认 BROM 侧设备（BROM / Preloader），显式跳过 Da。
    //    真正的 atLeast（Preloader / Da）语义不变，仍是"阶段 >= atLeast"。
    const bool wantBromSide = (atLeast == DeviceStage::Disconnected);

    // BROM 侧优先级：BROM > Preloader。这和 enum 的数值序**相反**（Preloader 的
    // 数值更大）—— 因为 Preloader（0x2000）说明设备里已经驻留了下载代理，
    // BROM 握手同样接不上它；同时看到两者时，敢用的只有还停在 BROM 的那台。
    auto bromSideRank = [](DeviceStage stage) {
        switch (stage) {
        case DeviceStage::Brom:      return 2;
        case DeviceStage::Preloader: return 1;
        default:                     return 0; // Da / Disconnected：BROM 侧不认
        }
    };

    const MtkUsbDevice* best = nullptr;
    for (const MtkUsbDevice& device : devices) {
        if (wantBromSide) {
            if (bromSideRank(device.stage) == 0) continue;
        } else if (static_cast<int>(device.stage) < static_cast<int>(atLeast)) {
            continue;
        }
        if (!best) {
            best = &device;
            continue;
        }
        // 优先：有 COM 口 > 阶段更高（BROM 侧口径下是 BROM 高于 Preloader）
        const bool hasPort = !device.comPort.isEmpty();
        const bool bestHasPort = !best->comPort.isEmpty();
        if (hasPort != bestHasPort) {
            if (hasPort) best = &device;
            continue;
        }
        const int rank = wantBromSide ? bromSideRank(device.stage)
                                      : static_cast<int>(device.stage);
        const int bestRank = wantBromSide ? bromSideRank(best->stage)
                                          : static_cast<int>(best->stage);
        if (rank > bestRank) best = &device;
    }

    if (!best) return false;
    if (out) *out = *best;
    return true;
}

// ── LibUsb 侧枚举（并列链路，不替代上面那条）────────────────────────────────

QVector<MtkUsbTarget> scanMtkUsbTargets()
{
    QVector<MtkUsbTarget> result;
#if !KC_MTK_USB
    // 本构建没编 libusb：明确返回空。调用方按"USB 不可用"回退串口，这是正常路径。
    return result;
#else
    // 自己 init 一个临时上下文：暴露给 libusb 的设备列表是"当前系统状态"，
    // 不复用 UsbTransport 的共享上下文，避免枚举期间把正在用设备的上下文 exit 掉。
    libusb_context* ctx = nullptr;
    if (libusb_init(&ctx) != 0 || !ctx) return result;

    libusb_device** list = nullptr;
    const ssize_t count = libusb_get_device_list(ctx, &list);
    if (count > 0 && list) {
        for (ssize_t i = 0; i < count; ++i) {
            libusb_device_descriptor desc{};
            if (libusb_get_device_descriptor(list[i], &desc) != 0) continue;
            if (desc.idVendor != kVidMtk) continue;

            // 🔴 只认上面那三种 PID（+ BROM 变体）。0x0E8D 底下还有一堆
            //    网卡/蓝牙/串口器件，不加过滤会把它们全当刷机口。
            const DeviceStage stage = stageFromPidExtended(desc.idProduct);
            if (stage == DeviceStage::Disconnected) continue;

            MtkUsbTarget target;
            target.stage = stage;
            target.vid = desc.idVendor;
            target.pid = desc.idProduct;
            target.busNumber = static_cast<int>(libusb_get_bus_number(list[i]));
            target.portPath = foldPortPathLibusb(list[i]);
            target.topoLabel = QStringLiteral("BUS %1 端口 %2")
                                   .arg(target.busNumber)
                                   .arg(target.portPath);
            result.append(target);
        }
    }
    libusb_free_device_list(list, 1);
    libusb_exit(ctx);
    return result;
#endif
}

bool findMtkUsbTarget(DeviceStage atLeast, MtkUsbTarget* out)
{
    const QVector<MtkUsbTarget> targets = scanMtkUsbTargets();
    if (targets.isEmpty()) return false;

    // 挑选口径与 findMtkDevice() 逐条对齐（那边有完整的缺陷背景说明）：
    //   · Disconnected → "BROM 侧可用"，只在 Brom/Preloader 里挑，显式跳过 Da；
    //   · 其它 atLeast → 阶段 >= atLeast。
    // 🔴 两条链路给出**不同**的答案会让"回退"变成掷骰子，所以口径必须一致。
    const bool wantBromSide = (atLeast == DeviceStage::Disconnected);
    auto bromSideRank = [](DeviceStage stage) {
        switch (stage) {
        case DeviceStage::Brom:      return 2;
        case DeviceStage::Preloader: return 1;
        default:                     return 0;
        }
    };

    const MtkUsbTarget* best = nullptr;
    for (const MtkUsbTarget& target : targets) {
        if (wantBromSide) {
            if (bromSideRank(target.stage) == 0) continue;
        } else if (static_cast<int>(target.stage) < static_cast<int>(atLeast)) {
            continue;
        }
        if (!best) {
            best = &target;
            continue;
        }
        // USB 侧没有"有没有 COM 口"这个维度可依，只按阶段优先级。
        const int rank = wantBromSide ? bromSideRank(target.stage)
                                      : static_cast<int>(target.stage);
        const int bestRank = wantBromSide ? bromSideRank(best->stage)
                                          : static_cast<int>(best->stage);
        if (rank > bestRank) best = &target;
    }

    if (!best) return false;
    if (out) *out = *best;
    return true;
}

} // namespace kc::mtk
