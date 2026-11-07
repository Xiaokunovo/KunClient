#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  MtkDeviceSession — 整机编排：BROM 会话 → 引导 DA → XFlash / XML（DA2）会话
//
//  这是 UI 唯一需要打交道的 MTK 对象。一次完整的 DA 引导（bootDa）流程：
//    ① 解析 DA 文件（MtkDaFile）→ 按 hw code 选条目；
//    ② 取 region[1] = DA1 → BROM 的 SEND_DA / JUMP_DA；
//    ③ 🔴 设备跳转后会以 PID 0x2001 **重新枚举**（Windows 下 COM 口号会变）
//       → 轮询发现 DA 口并换掉 transport；
//    ④ 等 0xC0 → SYNC → SETUP_ENVIRONMENT → SETUP_HW_INIT_PARAMS → 读回 SYNC；
//    ⑤ 若 connection agent == "brom"：需要 DRAM 参数（EMI）—— 从 preloader 里抠；
//    ⑥ 取 region[2] = DA2（去掉尾部签名）→ BOOT_TO 引导到 stage2；
//    ⑦ SLA 状态探一下：启用则明确告知"不支持 SLA"而不是静默失败。
//
//  两条并行的 DA 会话形态（**互斥**，一台设备上只会有一条）：
//    · bootDa()    → XflashSession：二进制 XFlash 包（12 字节包头），主流平台；
//    · bootDaXml() → XmlSession    ：文本 / XML 命令（`CMD:START` + NUL），
//                                    MTK_DA_v6 XML DA 覆盖 XFlash 覆盖不到的新平台。
//  两者都不持有 transport（归 BromSession），都必须在 ~MtkDeviceSession 里**先于**
//  BROM 销毁 —— 见 .cpp 析构函数的顺序说明。
//
//  🔴 全程在 worker 线程执行（阻塞 IO）。一个实例一个线程。
// ─────────────────────────────────────────────────────────────────────────────

#include "kc/mtk/MtkTypes.h"

#include <QByteArray>
#include <QObject>
#include <QString>
#include <QVector>

#include <cstdint>
#include <functional>

namespace kc::mtk {

class BromSession;
class XflashSession;
class XmlSession;
struct DaEntry;

class MtkDeviceSession : public QObject {
    Q_OBJECT

public:
    using CancelFn = std::function<bool()>;
    using ProgressFn = std::function<void(qint64 done, qint64 total)>;

    /// 打开设备并完成 BROM 握手 + 读 HW code。失败返回 nullptr。
    ///
    /// @param comPort    usbser 呈现的 COM 口（"COM7"）。**必填** —— 它同时是
    ///                   LibUsb 直连失败后的回退目标，也是 DA 重新枚举时的定位锚点。
    /// @param error      失败原因
    /// @param cancel     取消回调
    /// @param preferUsb  true（默认）= 先试 LibUsb 直连 bulk 通道，失败**自动回退**到
    ///                   上面那个 COM 口；false = 直接用串口（加这个参数之前的旧行为）。
    ///                   🔴 回退是默认且静默的：没有 WinUSB/libusbK 绑定的机器占绝大多数，
    ///                   LibUsb 的任何失败都只写一行日志，绝不能让以前能连的设备连不上。
    ///
    /// 实际走哪条通道可查 usingUsb() / channelName()；两条路径各有一行 info 日志明示。
    static MtkDeviceSession* openBrom(const QString& comPort, QString* error,
                                      CancelFn cancel = CancelFn(),
                                      bool preferUsb = true);

    ~MtkDeviceSession() override;

    BromSession* brom() const { return m_brom; }
    XflashSession* xflash() const { return m_xflash; }
    /// XML（文本）DA 会话；未走 bootDaXml() 时为空。
    XmlSession* xml() const { return m_xml; }
    /// DA 高速通道是否就绪（XFlash 或 XML，任一条即可）。
    bool daReady() const;

    uint16_t hwCode() const { return m_hwCode; }
    QString comPort() const { return m_comPort; }

    /// 本次会话实际走的是哪条通道：true = LibUsb 直连 bulk，false = usbser/COM 口。
    bool usingUsb() const { return m_usingUsb; }
    /// 通道的人类可读名（日志 / 状态栏用），例：
    ///   "LibUsb 直连 BUS 3 端口 2（bulk EP OUT 0x01 / IN 0x81，包长 512B）"
    ///   "COM7（usbser 115200 8N1）"
    QString channelName() const;

    void setCancelFn(CancelFn fn);
    void setProgressFn(ProgressFn fn);

    /// 从 preloader 镜像里抠出 DRAM 参数（MTK_BLOADER_INFO_v* / MTK_BIN 段）。
    /// 抠不出来返回空（调用方只警告，不判死）。
    static QByteArray extractEmi(const QByteArray& preloader);

    /**
     * 完整引导 DA（**二进制 XFlash** 路径）。
     * @param daPath        MTK_AllInOne_DA.bin / MTK_DA_*.bin
     * @param preloaderPath preloader 分区镜像（可空；仅当设备要求 EMI 时才需要）
     * @param error         失败原因
     * @return 成功返回 true（此后 xflash() 非空）
     */
    bool bootDa(const QString& daPath, const QString& preloaderPath, QString* error);

    /**
     * 引导 DA 的 **XML（文本）** 路径：上传 DA1 并跳转，然后建立 XmlSession。
     *
     * ✅ 已实现：DA 文件解析 / 选条目 / 上传 DA1 / JUMP_DA / 换 DA 口 /
     *    建立 XmlSession（transport 仍是 BROM 那条，所有权不变）。
     * ⛔ TODO（**未实现，恒返回 false**）：JUMP_DA 之后**文本 DA 的就绪判据与
     *    握手序列**。XFlash 路径靠"收到 1 字节 0xC0 → SYNC 流包"确认 DA 起来，
     *    而文本 DA 是否也发 0xC0、第一条文本命令是什么（`CMD:START`？），
     *    公开资料不足以确定 —— 猜错的后果是把一条格式不对的文本写进 DA，
     *    设备侧表现为无响应，排查方向会被引到线材/驱动上。
     *    真机抓包确认后，补齐点就在本函数末尾的 TODO 处。
     * @return 当前实现下**总是 false**，并把"未实现"写进 *error。
     */
    bool bootDaXml(const QString& daPath, const QString& preloaderPath, QString* error);

signals:
    void logLine(const QString& level, const QString& message);
    void progressChanged(qint64 done, qint64 total);

private:
    explicit MtkDeviceSession(QObject* parent = nullptr);

    bool cancelled() const;
    void log(const QString& level, const QString& message);
    bool reopenDaTransport(QString* error);

    /// 把「本次会话走的是哪条通道」写进日志。
    /// 🔴 为什么要排队：openBrom() 是同步工厂，调用方（MtkWorker）在它**返回之后**
    ///    才 connect(logLine, ...) —— 在 openBrom() 里直接 emit 的行会被丢掉。
    ///    这里用带 context 的 queued invoke：调用方连好之后再送达；若会话在送达前
    ///    就被销毁，Qt 会按 context 自动取消这次调用（不会野指针）。
    void announceChannel();

    /// 解析 DA 文件并选条目（bootDa / bootDaXml 共用）。
    /// 成功时 *entry / *da1 / *da2 指向 entries 内的数据（entries 由调用方持有）。
    bool pickDaEntry(const QString& daPath, QVector<DaEntry>* entries, const DaEntry** entry,
                     QString* error);

    /// 上传 DA1 + JUMP_DA + 换到 DA 口（两条路径的前半段完全一样）。
    bool uploadDa1AndJump(const QString& daPath, const DaEntry& entry, QString* error);

    BromSession* m_brom = nullptr;
    XflashSession* m_xflash = nullptr;
    XmlSession* m_xml = nullptr;
    bool m_daReady = false;
    CancelFn m_cancel;
    ProgressFn m_progress;
    QString m_comPort;
    uint16_t m_hwCode = 0;

    // ── 传输通道选择（见 openBrom 的 preferUsb 说明）────────────────────────
    bool m_usingUsb = false;             // 当前通道是不是 LibUsb 直连
    QString m_usbEndpointSummary;        // 在 USB 通道时给 channelName() 用的端点摘要
    /// 回退到串口时的原因（LibUsb 那条路为什么没用上）；空 = 没试过或没回退。
    QString m_usbFallbackNote;
};

} // namespace kc::mtk

