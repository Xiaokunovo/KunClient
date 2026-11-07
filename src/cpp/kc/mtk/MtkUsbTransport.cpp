// ─────────────────────────────────────────────────────────────────────────────
//  MtkUsbTransport — LibUsb 直连实现（见 .h 的完整说明）
//
//  本文件的全部 libusb 调用都压在 KC_MTK_USB 开关后面：
//    · KC_MTK_USB=1（CMake 找到 usb-1.0）→ 正常实现；
//    · KC_MTK_USB=0（没装 libusb / 用户 -DKC_MTK_USB=OFF）→ 只编一个恒失败的空壳，
//      不 include 任何 libusb 头、不产生任何外部符号 → 没装 libusb 的机器照样能编过，
//      MtkDeviceSession 照常回退到串口。
//  这就是"降级编译"的实现方式：**编不过的情况根本不存在**，只有"用不了"。
// ─────────────────────────────────────────────────────────────────────────────

#include "kc/mtk/MtkUsbTransport.h"

#include "kc/mtk/MtkTypes.h"

#include <QDeadlineTimer>
#include <QMutex>
#include <QStringList>

#include <cstring>

#ifndef KC_MTK_USB
#define KC_MTK_USB 0
#endif

#if KC_MTK_USB
#include <libusb.h>
#endif

namespace kc::mtk {

#if KC_MTK_USB
namespace {

// ── libusb 上下文的进程级共享 ──────────────────────────────────────────────
//  libusb_init() 在 Windows 上会建一个内部线程 + 设备通知句柄；每台设备每次重连
//  都初始化/销毁一遍太浪费（reopenDaTransport 的轮询会连续调几十次枚举）。
//  这里做一个引用计数的共享上下文：第一个使用者 init，最后一个放手时 exit。
QMutex g_ctxMutex;
libusb_context* g_ctx = nullptr;
int g_ctxRefs = 0;

libusb_context* acquireContext(QString* why)
{
    QMutexLocker locker(&g_ctxMutex);
    if (!g_ctx) {
        libusb_context* ctx = nullptr;
        const int rc = libusb_init(&ctx);
        if (rc != 0) {
            if (why) {
                *why = QStringLiteral("libusb 初始化失败（%1）").arg(QString::fromLatin1(libusb_error_name(rc)));
            }
            return nullptr;
        }
        g_ctx = ctx;
    }
    ++g_ctxRefs;
    return g_ctx;
}

void releaseContext()
{
    QMutexLocker locker(&g_ctxMutex);
    if (g_ctxRefs > 0) --g_ctxRefs;
    if (g_ctxRefs == 0 && g_ctx) {
        libusb_exit(g_ctx);
        g_ctx = nullptr;
    }
}

/// USB 拓扑地址折叠：每个 hub 端口号占 4 bit（USB2/3 hub 端口号 1..15 全落在这里），
/// 深 7 级也只要 28 bit，塞得进 int 且**不丢信息**。
/// 🔴 它不是"标准的 port path"，只用来在「同 VID/PID 插了两台」时区分谁是谁；
///    端口号 > 15 的罕见拓扑会饱和到 15（此时退化成"认第一台"）。
int foldPortPath(libusb_device* dev)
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

/// 在配置描述符里找「同时有 bulk IN 与 bulk OUT」的接口。
/// MTK 的 BROM 接口就是 0x81(IN) / 0x01(OUT) 这一对；找不到就没有任何意义继续。
struct EndpointPair {
    uint8_t interfaceNumber = 0;
    uint8_t epIn = 0;
    uint8_t epOut = 0;
    int epInMaxPacket = 0;
    int epOutMaxPacket = 0;
};

bool findBulkEndpoints(libusb_device* dev, EndpointPair* out)
{
    libusb_config_descriptor* cfg = nullptr;
    if (libusb_get_active_config_descriptor(dev, &cfg) != 0 || !cfg) {
        // 设备可能还没被配置（刚枚举出来），退一步读第 0 号配置。
        if (libusb_get_config_descriptor(dev, 0, &cfg) != 0 || !cfg) return false;
    }

    bool found = false;
    for (int i = 0; i < cfg->bNumInterfaces && !found; ++i) {
        const libusb_interface& intf = cfg->interface[i];
        for (int a = 0; a < intf.num_altsetting && !found; ++a) {
            const libusb_interface_descriptor& alt = intf.altsetting[a];
            EndpointPair pair;
            pair.interfaceNumber = alt.bInterfaceNumber;
            for (int e = 0; e < alt.bNumEndpoints; ++e) {
                const libusb_endpoint_descriptor& ep = alt.endpoint[e];
                const bool isBulk = (ep.bmAttributes & LIBUSB_TRANSFER_TYPE_MASK)
                                    == LIBUSB_TRANSFER_TYPE_BULK;
                if (!isBulk) continue;
                // wMaxPacketSize 的低 11 位是包长，高位是高速端点的附加事务数。
                const int packet = static_cast<int>(ep.wMaxPacketSize & 0x7FF);
                if (ep.bEndpointAddress & LIBUSB_ENDPOINT_IN) {
                    if (pair.epIn == 0) {
                        pair.epIn = ep.bEndpointAddress;
                        pair.epInMaxPacket = packet;
                    }
                } else if (pair.epOut == 0) {
                    pair.epOut = ep.bEndpointAddress;
                    pair.epOutMaxPacket = packet;
                }
            }
            if (pair.epIn && pair.epOut) {
                *out = pair;
                found = true;
            }
        }
    }

    libusb_free_config_descriptor(cfg);
    return found;
}

/// libusb 错误码 → 人话。回退日志要能让人知道"为什么没用上 USB"。
QString describeError(int rc)
{
    const QString name = QString::fromLatin1(libusb_error_name(rc));
    switch (rc) {
    case LIBUSB_ERROR_ACCESS:
        return QStringLiteral("%1：设备被其它程序占用，或绑定驱动的权限不允许共享").arg(name);
    case LIBUSB_ERROR_NOT_FOUND:
    case LIBUSB_ERROR_NOT_SUPPORTED:
        return QStringLiteral("%1：设备没有绑定 WinUSB/libusbK 驱动（大概率还是 usbser）").arg(name);
    case LIBUSB_ERROR_NO_DEVICE:
        return QStringLiteral("%1：设备已断开").arg(name);
    case LIBUSB_ERROR_BUSY:
        return QStringLiteral("%1：接口被占用").arg(name);
    case LIBUSB_ERROR_TIMEOUT:
        return QStringLiteral("%1：超时").arg(name);
    case LIBUSB_ERROR_PIPE:
        return QStringLiteral("%1：端点 stall").arg(name);
    default:
        return name;
    }
}

} // namespace
#endif // KC_MTK_USB

// ── 生命周期 ────────────────────────────────────────────────────────────────

struct UsbTransport::Private {
#if KC_MTK_USB
    libusb_device_handle* handle = nullptr;
    EndpointPair endpoints;
    bool claimed = false;
    bool contextHeld = false;
#endif
};

UsbTransport::UsbTransport(quint16 vid, quint16 pid, int busNumber, int portPath)
    : d(new Private)
    , m_vid(vid)
    , m_pid(pid)
    , m_busNumber(busNumber)
    , m_portPath(portPath)
{
    if (m_vid == 0) m_vid = kVidMtk;
}

UsbTransport::~UsbTransport()
{
    close();
    delete d;
    d = nullptr;
}

bool UsbTransport::compiled()
{
#if KC_MTK_USB
    return true;
#else
    return false;
#endif
}

bool UsbTransport::open()
{
    close();

#if !KC_MTK_USB
    m_lastError = QStringLiteral("本构建未包含 libusb（CMake 没找到 usb-1.0 或 KC_MTK_USB=OFF）");
    return false;
#else
    QString why;
    libusb_context* ctx = acquireContext(&why);
    if (!ctx) {
        m_lastError = why;
        return false;
    }
    d->contextHeld = true;

    libusb_device** list = nullptr;
    const ssize_t count = libusb_get_device_list(ctx, &list);
    if (count < 0 || !list) {
        m_lastError = QStringLiteral("枚举 USB 设备失败（%1）").arg(describeError(static_cast<int>(count)));
        libusb_free_device_list(list, 1);
        close();
        return false;
    }

    libusb_device* chosen = nullptr;
    QStringList seen;      // 命中了 VID/PID 但拓扑对不上的设备（诊断用）
    for (ssize_t i = 0; i < count; ++i) {
        libusb_device* dev = list[i];
        libusb_device_descriptor desc{};
        if (libusb_get_device_descriptor(dev, &desc) != 0) continue;
        if (desc.idVendor != m_vid) continue;
        if (m_pid != 0 && desc.idProduct != m_pid) continue;

        const int bus = static_cast<int>(libusb_get_bus_number(dev));
        const int path = foldPortPath(dev);
        // 调用方给了拓扑地址就严格对齐；没给（bus=0 / portPath=0）就按 VID/PID 认第一台。
        if (m_busNumber != 0 && bus != m_busNumber) {
            seen.append(QStringLiteral("BUS %1 端口 %2").arg(bus).arg(path));
            continue;
        }
        if (m_portPath != 0 && path != m_portPath) {
            seen.append(QStringLiteral("BUS %1 端口 %2").arg(bus).arg(path));
            continue;
        }
        chosen = dev;
        break;
    }

    if (!chosen) {
        if (seen.isEmpty()) {
            m_lastError = QStringLiteral("libusb 看不到 VID 0x%1 / PID 0x%2 的设备"
                                         "（设备可能只绑了 usbser，libusb 无权限访问）")
                              .arg(m_vid, 4, 16, QLatin1Char('0'))
                              .arg(m_pid, 4, 16, QLatin1Char('0'));
        } else {
            m_lastError = QStringLiteral("按拓扑地址找不到设备（libusb 看到的是 %1）")
                              .arg(seen.join(QStringLiteral(" / ")));
        }
        libusb_free_device_list(list, 1);
        close();
        return false;
    }

    EndpointPair endpoints;
    const bool hasEndpoints = findBulkEndpoints(chosen, &endpoints);

    libusb_device_handle* handle = nullptr;
    const int openRc = libusb_open(chosen, &handle);
    libusb_free_device_list(list, 1);   // handle 自带引用，列表可以立刻释放
    if (openRc != 0 || !handle) {
        m_lastError = QStringLiteral("打开 USB 设备失败（%1）").arg(describeError(openRc));
        close();
        return false;
    }
    d->handle = handle;

    if (!hasEndpoints) {
        m_lastError = QStringLiteral("设备接口里没有成对的 bulk IN/OUT 端点（不是 MTK BROM/DA 口？）");
        close();
        return false;
    }
    d->endpoints = endpoints;

#if !defined(_WIN32)
    // Linux/macOS 上要先从内核驱动手里抢接口；Windows 不走这条（驱动由 INF 决定）。
    libusb_set_auto_detach_kernel_driver(handle, 1);
#endif

    const int claimRc = libusb_claim_interface(handle, static_cast<int>(endpoints.interfaceNumber));
    if (claimRc != 0) {
        m_lastError = QStringLiteral("占用接口 %1 失败（%2）")
                          .arg(endpoints.interfaceNumber)
                          .arg(describeError(claimRc));
        close();
        return false;
    }
    d->claimed = true;

    // 端点可能有残留状态（上一次会话被打断），清一次 HALT 才能保证首包不丢。
    libusb_clear_halt(handle, endpoints.epIn);
    libusb_clear_halt(handle, endpoints.epOut);

    m_lastError.clear();
    return true;
#endif // KC_MTK_USB
}

void UsbTransport::close()
{
#if KC_MTK_USB
    if (d->handle) {
        if (d->claimed) {
            libusb_release_interface(d->handle, static_cast<int>(d->endpoints.interfaceNumber));
            d->claimed = false;
        }
        libusb_close(d->handle);
        d->handle = nullptr;
    }
    if (d->contextHeld) {
        releaseContext();
        d->contextHeld = false;
    }
    d->endpoints = EndpointPair{};
#endif
}

// ── ITransport ──────────────────────────────────────────────────────────────

bool UsbTransport::isOpen() const
{
#if KC_MTK_USB
    return d->handle != nullptr && d->claimed;
#else
    return false;
#endif
}

QString UsbTransport::lastError() const
{
    return m_lastError.isEmpty() ? QStringLiteral("USB 通道未打开") : m_lastError;
}

int UsbTransport::maxWritePacket() const
{
#if KC_MTK_USB
    // 真值优先。取不到 EP 描述时用串口那套回退值，保证调用方拿到的永远是正数
    // （BromSession::uploadData 会 qMax(1, ...) 兜底，但这里先给对更好）。
    if (isOpen() && d->endpoints.epOutMaxPacket > 0) return d->endpoints.epOutMaxPacket;
#endif
    return kBromFallbackMaxPacket;
}

uint8_t UsbTransport::outEndpoint() const
{
#if KC_MTK_USB
    return d->endpoints.epOut;
#else
    return 0;
#endif
}

uint8_t UsbTransport::inEndpoint() const
{
#if KC_MTK_USB
    return d->endpoints.epIn;
#else
    return 0;
#endif
}

QString UsbTransport::endpointSummary() const
{
#if KC_MTK_USB
    if (!isOpen()) return QString();
    return QStringLiteral("bulk EP OUT 0x%1 / IN 0x%2，包长 %3B")
        .arg(d->endpoints.epOut, 2, 16, QLatin1Char('0'))
        .arg(d->endpoints.epIn, 2, 16, QLatin1Char('0'))
        .arg(d->endpoints.epOutMaxPacket);
#else
    return QString();
#endif
}

bool UsbTransport::write(const QByteArray& data)
{
#if !KC_MTK_USB
    Q_UNUSED(data)
    m_lastError = QStringLiteral("本构建未包含 libusb");
    return false;
#else
    if (!isOpen()) {
        m_lastError = QStringLiteral("USB 通道未打开");
        return false;
    }

    if (data.isEmpty()) {
        // 0 长度 bulk 传输 = ZLP，等价串口路径那次 "flush 一拍"。
        // 🔴 失败不算错：这条边界在 USB 上可有可无（每次 bulk 传输本身就是完整
        //    transfer），设备/后端拒绝 ZLP 时继续跑比中断上传安全得多。
        //    缓冲区给一个非空指针：libusb 的 Windows 后端在 length=0 时仍会登记
        //    这个地址，传 nullptr 属于未定义用法。
        unsigned char dummy = 0;
        int transferred = 0;
        libusb_bulk_transfer(d->handle, d->endpoints.epOut, &dummy, 0, &transferred, 1000);
        return true;
    }

    // 单次 bulk 传输的内部上限。调用方（BromSession::uploadData / XflashSession::sendData）
    // 已经按 maxWritePacket 分块了，这里只是防止某个调用方一次塞进来几十 MB 时
    // 让驱动层吃不下（Windows 的批量传输长度上限与内存连续块相关）。
    constexpr int kMaxChunk = 256 * 1024;
    int pos = 0;
    while (pos < data.size()) {
        const int chunk = qMin(kMaxChunk, data.size() - pos);
        int transferred = 0;
        const int rc = libusb_bulk_transfer(
            d->handle, d->endpoints.epOut,
            reinterpret_cast<unsigned char*>(const_cast<char*>(data.constData() + pos)),
            chunk, &transferred, 5000);
        if (rc == 0) {
            pos += transferred;
            if (transferred == 0) {
                // 一个字节都没发出去：继续循环会空转，直接判失败交给上层重试/报错。
                m_lastError = QStringLiteral("bulk 写入 0 字节（设备未接收）");
                return false;
            }
            continue;
        }
        if (rc == LIBUSB_ERROR_TIMEOUT) {
            // 超时前可能已写进去一部分（transferred > 0）：算进去再重试剩下的。
            pos += transferred;
            if (transferred == 0) {
                m_lastError = QStringLiteral("bulk 写入超时");
                return false;
            }
            continue;
        }
        if (rc == LIBUSB_ERROR_PIPE) {
            // 端点 stall：清掉 HALT 再试一次，仍失败就交给上层。
            libusb_clear_halt(d->handle, d->endpoints.epOut);
            m_lastError = QStringLiteral("bulk 写入被 stall（%1）").arg(describeError(rc));
            return false;
        }
        m_lastError = QStringLiteral("bulk 写入失败（%1）").arg(describeError(rc));
        return false;
    }

    // 🔴 这里**故意不**套用 AppSettings::mtkPacketDelayMs() 的兼容模式间隔。
    //    那个 3 ms 是给 usbser 的：串口驱动在连续满速写入时会丢字节，需要给设备
    //    侧接收窗口留时间。bulk 端点每次传输自带包边界与 ACK，不存在这个丢包模式，
    //    加延时只会把"走 USB 图快"的收益吃光（512B/3ms ≈ 170KB/s，比串口还慢）。
    return true;
#endif
}

QByteArray UsbTransport::readExact(int bytes, int timeoutMs)
{
    QByteArray out;
#if !KC_MTK_USB
    Q_UNUSED(bytes)
    Q_UNUSED(timeoutMs)
    m_lastError = QStringLiteral("本构建未包含 libusb");
    return out;
#else
    if (!isOpen() || bytes <= 0) return out;
    out.reserve(bytes);

    // 一次 bulk 传输的内部缓冲上限。协议层的单次 readExact 最大也就几 MB（读回分区
    // 走的是分块循环），64 KB 足够且不必在栈上开大数组。
    static constexpr int kReadChunk = 64 * 1024;
    QByteArray buffer(kReadChunk, Qt::Uninitialized);

    QDeadlineTimer deadline(timeoutMs);
    while (out.size() < bytes) {
        const qint64 remaining = deadline.remainingTime();
        if (remaining <= 0) break;

        // 只读到「还差多少」为止：多读会吃掉下一帧的字节（XFlash 的包头解析是严格
        // 顺序读，多读一个字节就会错位）。
        const int chunk = qMin(kReadChunk, bytes - out.size());
        int transferred = 0;
        const int rc = libusb_bulk_transfer(d->handle, d->endpoints.epIn,
                                            reinterpret_cast<unsigned char*>(buffer.data()),
                                            chunk, &transferred,
                                            static_cast<unsigned int>(qMax<qint64>(1, remaining)));
        if (transferred > 0) {
            out.append(buffer.constData(), transferred);
            continue;   // 还有剩就继续，期限到了循环自己会退出
        }
        if (rc == 0) {
            // 传输成功但 0 字节：真正的 ZLP。继续问设备要，直到期限耗尽。
            continue;
        }
        if (rc == LIBUSB_ERROR_TIMEOUT) {
            // 契约：超时返回**已读部分**，由协议层判定够不够。
            break;
        }
        if (rc == LIBUSB_ERROR_PIPE) {
            libusb_clear_halt(d->handle, d->endpoints.epIn);
            m_lastError = QStringLiteral("bulk 读取被 stall");
            break;
        }
        m_lastError = QStringLiteral("bulk 读取失败（%1）").arg(describeError(rc));
        break;
    }
    return out;
#endif
}

void UsbTransport::clear()
{
#if !KC_MTK_USB
    // 空壳：没编 libusb 时这个类恒不可用，清缓冲无事可做。
#else
    if (!isOpen()) return;
    // 把 IN 端点上残留的字节读掉丢掉 —— 等价 QSerialPort::clear(Input)。
    // 每次用 1 ms 超时快速试探，连续"有数据"才继续，最多清 64 KB 防止死循环。
    unsigned char buffer[4096];
    int drained = 0;
    while (drained < 64 * 1024) {
        int transferred = 0;
        const int rc = libusb_bulk_transfer(d->handle, d->endpoints.epIn, buffer,
                                            static_cast<int>(sizeof(buffer)),
                                            &transferred, 1);
        if (transferred > 0) {
            drained += transferred;
            continue;
        }
        if (rc == LIBUSB_ERROR_TIMEOUT) break;   // 没东西了
        if (rc == LIBUSB_ERROR_PIPE) {
            libusb_clear_halt(d->handle, d->endpoints.epIn);
            break;
        }
        break;
    }
#endif
}

} // namespace kc::mtk
