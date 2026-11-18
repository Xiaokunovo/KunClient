#include "kc/mtk/MtkDeviceSession.h"

#include "kc/mtk/MtkBrom.h"
#include "kc/mtk/MtkDaFile.h"
#include "kc/mtk/MtkDevice.h"
#include "kc/mtk/MtkTransport.h"
#include "kc/mtk/MtkUsbTransport.h"
#include "kc/mtk/MtkXflash.h"
#include "kc/mtk/MtkXmlSession.h"
#include "kc/mtk/MtkXmlDa.h"

#include <QDateTime>
#include <QFile>
#include <QPair>
#include <QThread>
#include <QtEndian>

namespace kc::mtk {
namespace {

// EMI 抽取实现已移到 MtkDaFile.cpp（extractEmiFromPreloader）——
// 那里不依赖 win32 设备层，协议单测可以直接覆盖它。

/// 引导失败的清理：把**所有**尚未收尾的会话删掉，连 BROM 一起。
/// 🔴 两条路径（XFlash / XML）共用同一份清理，顺序也必须一致：
///    先删借用 transport 的 DA 会话，最后删拥有 transport 的 BROM ——
///    反过来会让 DA 会话在析构时访问已释放的 transport。
struct BootAttempt {
    XflashSession*& xflash;
    XmlSession*& xml;
    BromSession*& brom;
    bool complete = false;
    BootAttempt(XflashSession*& xf, XmlSession*& xs, BromSession*& br)
        : xflash(xf), xml(xs), brom(br) {}
    ~BootAttempt()
    {
        if (complete) return;
        delete xflash;
        xflash = nullptr;
        delete xml;
        xml = nullptr;
        delete brom;
        brom = nullptr;
    }
};

} // namespace

MtkDeviceSession::MtkDeviceSession(QObject* parent)
    : QObject(parent)
{
}

MtkDeviceSession::~MtkDeviceSession()
{
    // 🔴 顺序不能改：先销毁**借用** transport 的 DA 会话（XFlash / XML），
    //    再释放**拥有** transport 的 BROM。反过来 = 在已释放的通道上析构。
    //    这与 MtkBrom 里 Ownership 的说明是同一条规则（Borrow vs Own）。
    delete m_xflash;
    m_xflash = nullptr;
    delete m_xml;
    m_xml = nullptr;
    delete m_brom;
    m_brom = nullptr;
}

bool MtkDeviceSession::daReady() const
{
    // XFlash 有 isUsable()（帧边界可信度）；XML 会话是文本帧，帧边界坏掉时
    // isUsable() 同样会置 false —— 两种都算"DA 通道不可用"。
    return m_daReady && ((m_xflash && m_xflash->isUsable()) || (m_xml && m_xml->isUsable()));
}

bool MtkDeviceSession::cancelled() const
{
    return m_cancel && m_cancel();
}

void MtkDeviceSession::log(const QString& level, const QString& message)
{
    emit logLine(level, message);
}

void MtkDeviceSession::setCancelFn(CancelFn fn)
{
    m_cancel = std::move(fn);
    if (m_brom) m_brom->setCancelFn(m_cancel);
    if (m_xflash) m_xflash->setCancelFn(m_cancel);
    if (m_xml) m_xml->setCancelFn(m_cancel);
}


void MtkDeviceSession::setProgressFn(ProgressFn fn)
{
    m_progress = std::move(fn);
    // XFlash 的回调始终同时发送 progressChanged 和调用当前 m_progress。
}

QString MtkDeviceSession::channelName() const
{
    if (m_usingUsb) {
        return QStringLiteral("LibUsb 直连%1")
            .arg(m_usbEndpointSummary.isEmpty() ? QString() : QStringLiteral("（%1）").arg(m_usbEndpointSummary));
    }
    return QStringLiteral("%1（usbser 115200 8N1）").arg(m_comPort);
}

void MtkDeviceSession::announceChannel()
{
    // 用 QueuedConnection + this 作 context：调用方在 openBrom() 返回后才 connect
    // logLine，直接 emit 会丢；排到事件循环里则一定送得到。会话若在这场投递之前
    // 就被销毁，Qt 按 context 自动取消 —— 不会野指针。
    // 注意：MtkDeviceSession 活在 worker 线程（QThread），事件循环由该线程跑，
    // 所以这行日志的时序是"connect 之后、下一条命令之前"，正好。
    const QString text = m_usingUsb
        ? QStringLiteral("MTK 通道：%1 —— 直连 bulk 传输，跳过 usbser").arg(channelName())
        : (m_usbFallbackNote.isEmpty()
               ? QStringLiteral("MTK 通道：%1").arg(channelName())
               : QStringLiteral("MTK 通道：%1 —— LibUsb 直连不可用（%2），已回退到 COM 口")
                     .arg(channelName(), m_usbFallbackNote));
    QMetaObject::invokeMethod(this, [this, text] {
        log(QStringLiteral("info"), text);
    }, Qt::QueuedConnection);
}

namespace {

/// 在 LibUsb 侧找到一台可做 BROM 握手的设备并打开它。
/// 成功返回打开好的 UsbTransport（调用方接管所有权），失败返回 nullptr 并写 *why。
/// 🔴 这里**所有**失败都只是"这条通道不可用"，不是错误 —— 调用方一律回退串口。
UsbTransport* openUsbBromTransport(QString* why)
{
    MtkUsbTarget target;
    if (!findMtkUsbTarget(DeviceStage::Disconnected, &target)) {
        if (why) {
            *why = UsbTransport::compiled()
                       ? QStringLiteral("libusb 侧没有可见的 MTK BROM 设备")
                       : QStringLiteral("本构建未包含 libusb");
        }
        return nullptr;
    }
    auto* usb = new UsbTransport(target.vid, target.pid, target.busNumber, target.portPath);
    if (!usb->open()) {
        if (why) *why = usb->lastError();
        delete usb;
        return nullptr;
    }
    return usb;
}

} // namespace

MtkDeviceSession* MtkDeviceSession::openBrom(const QString& comPort, QString* error,
                                             CancelFn cancel, bool preferUsb)
{
    if (cancel && cancel()) {
        if (error) *error = QStringLiteral("已取消");
        return nullptr;
    }

    // ─────────────────────────────────────────────────────────────────────────
    //  ① LibUsb 直连（默认先试）。任何失败都只写日志，然后落到 ② 的串口路径。
    //     🔴 这一段**不允许**让任何一台以前能连的设备连不上：所有出口都是"回退"，
    //        没有一条是 return nullptr（取消除外）。
    // ─────────────────────────────────────────────────────────────────────────
    QString usbNote;
    if (preferUsb) {
        if (UsbTransport* usb = openUsbBromTransport(&usbNote)) {
            auto* attempt = new MtkDeviceSession();
            attempt->m_comPort = comPort;
            attempt->m_usingUsb = true;
            attempt->m_usbEndpointSummary = usb->endpointSummary();
            attempt->m_brom = new BromSession(usb, attempt);   // 接管 usb 所有权
            attempt->setCancelFn(cancel);
            QObject::connect(attempt->m_brom, &BromSession::logLine, attempt,
                             &MtkDeviceSession::logLine);

            QString usbError;
            uint16_t hwCode = 0;
            const bool ok = attempt->m_brom->handshake(&usbError)
                            && !attempt->cancelled()
                            && attempt->m_brom->getHwCode(&hwCode, &usbError)
                            && !attempt->cancelled();

            if (ok) {
                attempt->m_hwCode = hwCode;
                attempt->announceChannel();
                return attempt;
            }

            // USB 通道握手/读 chip id 失败 → 释放它（析构连带关 handle），回退串口。
            // usbError 里是失败原因，拼进 usbNote 让回退日志能说明白。
            if (!usbError.isEmpty()) usbNote = usbError;
            delete attempt;
            if (cancel && cancel()) {
                if (error) *error = QStringLiteral("已取消");
                return nullptr;
            }
        }
        // 走到这里 = USB 这条路没成，下面是**唯一**的失败可见度：一行 info。
        // 用 info 不用 warning：这是绝大多数机器的正常路径，不是告警。
        if (cancel && cancel()) {
            if (error) *error = QStringLiteral("已取消");
            return nullptr;
        }
    }

    // ─────────────────────────────────────────────────────────────────────────
    //  ② 串口路径 —— 加 LibUsb 之前的老逻辑，行为一字未改。
    // ─────────────────────────────────────────────────────────────────────────
    if (comPort.isEmpty()) {
        // 只可能发生在"调用方本来就只想走 USB"的场景（设备绑 WinUSB 时没有 COM 口）。
        // USB 那条已经失败了，这里没有可回退的目标 —— 把两条路的原因都说清楚。
        if (error) {
            *error = QStringLiteral("没有可用的 MTK 通道：未指定 COM 口（USB 直连设备通常没有"
                                    "COM 口），且 LibUsb 直连失败（%1）")
                         .arg(usbNote.isEmpty() ? QStringLiteral("未尝试") : usbNote);
        }
        return nullptr;
    }

    auto* tp = new SerialTransport(comPort);
    if (!tp->open()) {
        if (error) {
            *error = QStringLiteral("打开 %1 失败：%2").arg(comPort, tp->lastError());
            if (preferUsb && !usbNote.isEmpty()) {
                *error += QStringLiteral("；LibUsb 直连也不可用（%1）").arg(usbNote);
            }
        }
        delete tp;
        return nullptr;
    }

    auto* session = new MtkDeviceSession();
    session->m_comPort = comPort;
    session->m_usingUsb = false;
    session->m_brom = new BromSession(tp, session);
    session->setCancelFn(std::move(cancel));
    QObject::connect(session->m_brom, &BromSession::logLine, session, &MtkDeviceSession::logLine);

    if (!session->m_brom->handshake(error) || session->cancelled()) {
        if (session->cancelled() && error) *error = QStringLiteral("已取消");
        delete session;
        return nullptr;
    }

    uint16_t hwCode = 0;
    if (!session->m_brom->getHwCode(&hwCode, error) || session->cancelled()) {
        if (session->cancelled() && error) *error = QStringLiteral("已取消");
        delete session;
        return nullptr;
    }
    session->m_hwCode = hwCode;
    if (preferUsb) {
        // 只有"试过 USB 但没用上"时才说明原因，避免 preferUsb=false 的调用方看到噪声。
        session->m_usbFallbackNote = usbNote.isEmpty() ? QStringLiteral("未知原因") : usbNote;
    }
    session->announceChannel();
    return session;
}

QByteArray MtkDeviceSession::extractEmi(const QByteArray& preloader)
{
    return extractEmiFromPreloader(preloader);
}

bool MtkDeviceSession::reopenDaTransport(QString* error)
{
    // JUMP_DA 之后设备通常以 PID 0x2001 重新枚举（Windows 下 usbser 重新绑定，
    // COM 口号常常会变）。这里只有**确认 DA 真的起来了**才允许继续：
    // 🔴 旧版"没等到新口号就沿用原端口并 return true"是错的 —— 设备若还停在
    //    BROM，DA2 握手会跑在那条 BROM 通道上，waitDaReady 干等 10 秒，最后报
    //    一句"等待 DA 就绪超时"，用户既看不出是哪个环节错、也没有可执行的动作。
    if (!m_brom) {
        if (error) *error = QStringLiteral("BROM 会话不存在");
        return false;
    }
    const QString oldPort = m_comPort;
    // 本次会话原本走的是哪条通道 —— DA 重新枚举必须**沿同一条链路**重开：
    //   · 原本走 USB：设备跳进 DA 后仍绑着 WinUSB，PID 变 0x2001、**没有 COM 口**，
    //     拿串口去打 DA 口必然打不开；
    //   · 原本走串口：照旧按口号找（usbser 重新绑定）。
    // 唯一例外：原本走 USB 但 DA 阶段换回了 usbser 绑定（换 DA 镜像/换线导致驱动
    // 重装），此时 USB 找不到、串口找得到 —— 那就**降级到串口**继续，不能判死。
    const bool wasUsb = m_usingUsb;

    // DA 重新枚举在 Windows 上偏慢（要等驱动重新绑定 + 分配口号），
    // 轮询 30 × 150ms ≈ 4.5s。预算给得太紧会把"慢一点但确实起来了"的机型判死。
    constexpr int kPollRounds = 30;
    constexpr int kPollIntervalMs = 150;
    MtkUsbDevice liveDa;
    MtkUsbTarget liveDaUsb;
    bool daFound = false;         // 串口侧找到了 DA 口
    bool daUsbFound = false;      // LibUsb 侧找到了 DA 设备
    bool sawDaWithoutPort = false;
    for (int i = 0; i < kPollRounds; ++i) {
        if (cancelled()) {
            if (error) *error = QStringLiteral("已取消");
            return false;
        }
        // USB 侧先看：原通道是 USB 时这是**唯一**能连上 DA 的路。
        if (wasUsb) {
            if (findMtkUsbTarget(DeviceStage::Da, &liveDaUsb)) {
                daUsbFound = true;
                break;
            }
        }
        // 这里刻意用 scanMtkDevices() 而不是 findMtkDevice()：需要**精确**看阶段，
        // 且要能分辨"DA 出现在原口号上"与"DA 已就绪但没分到口号"两种局面。
        for (const MtkUsbDevice& device : scanMtkDevices()) {
            if (device.stage != DeviceStage::Da) continue;
            if (device.comPort.isEmpty()) {
                // 已经枚举成 0x2001 了但 usbser 还没绑上（或驱动缺失）——
                // 继续等它分到 COM 口；等不到就给出针对性的报错，而不是"超时"。
                sawDaWithoutPort = true;
                continue;
            }
            liveDa = device;
            daFound = true;
            break;
        }
        if (daFound) break;
        QThread::msleep(kPollIntervalMs);
    }

    // ① 原通道是 USB，且 libusb 侧看到了 DA → 用 USB 重开。
    if (wasUsb && daUsbFound) {
        // 旧句柄指向的设备实例已经消失（重新枚举），先关掉再开，避免占用冲突。
        m_brom->replaceTransport(nullptr);
        auto* usb = new UsbTransport(liveDaUsb.vid, liveDaUsb.pid,
                                     liveDaUsb.busNumber, liveDaUsb.portPath);
        if (usb->open()) {
            m_usbEndpointSummary = usb->endpointSummary();
            m_brom->replaceTransport(usb);
            m_usingUsb = true;
            log(QStringLiteral("success"),
                QStringLiteral("设备已切到 DA 通道（PID 0x%1，%2）")
                    .arg(liveDaUsb.pid, 4, 16, QLatin1Char('0'))
                    .arg(liveDaUsb.topoLabel));
            return true;
        }
        // 🔴 USB 重开失败 → **不判死**：DA 阶段有可能换回了 usbser 绑定
        //    （换 DA 镜像 / 换线会让 Windows 重新按 INF 绑定驱动）。补扫一次串口侧，
        //    能找到 DA 口就降级到串口继续；两条都找不到才报错。
        const QString usbWhy = usb->lastError();
        delete usb;
        log(QStringLiteral("info"),
            QStringLiteral("DA 阶段 LibUsb 重开失败（%1），改查 COM 口").arg(usbWhy));
        for (const MtkUsbDevice& device : scanMtkDevices()) {
            if (device.stage != DeviceStage::Da || device.comPort.isEmpty()) continue;
            liveDa = device;
            daFound = true;
            break;
        }
        if (daFound) {
            m_usingUsb = false;
        } else {
            if (error) {
                *error = QStringLiteral("DA 已在 USB 上枚举（PID 0x2001）但打不开（%1），"
                                        "串口侧也没有 DA 口：请检查 WinUSB 驱动绑定后重新插拔重试")
                             .arg(usbWhy);
            }
            return false;
        }
    }

    if (daFound) {
        const bool samePort = !oldPort.isEmpty()
                              && liveDa.comPort.compare(oldPort, Qt::CaseInsensitive) == 0;
        if (samePort) {
            // 🔴 原口号上重新枚举成 0x2001：旧句柄指向的设备实例已经消失，
            //    必须先把旧搬运工关掉再重开，否则 Windows 会以"端口被占用"失败。
            //    （replaceTransport(nullptr) 会 delete 旧 transport → close 端口。）
            m_brom->replaceTransport(nullptr);
        }
        // 原通道是 USB 的那条已经被 replaceTransport(nullptr) 关掉了；这里只补装新
        // transport，不用再关一次（重复关是 no-op，但少一次分支就少一个错处）。
        auto* tp = new SerialTransport(liveDa.comPort);
        if (!tp->open()) {
            if (error) {
                *error = QStringLiteral("打开 DA 口 %1 失败：%2").arg(liveDa.comPort, tp->lastError());
            }
            delete tp;
            return false;
        }
        m_brom->replaceTransport(tp);
        m_comPort = liveDa.comPort;
        m_usingUsb = false;
        log(QStringLiteral("success"),
            QStringLiteral("设备已切到 DA 口 %1（PID 0x%2）%3")
                .arg(liveDa.comPort)
                .arg(liveDa.pid, 4, 16, QLatin1Char('0'))
                .arg(samePort ? QStringLiteral("（未换口号，已重新打开）") : QString()));
        return true;
    }

    // 没等到任何 DA 口（PID 0x2001）。最后再判一次现状，给出**能执行**的结论：
    //   · DA 已枚举但一直没口号     → 驱动问题，插拔也救不了，要重装 MTK USB 驱动；
    //   · 原口号还在、但阶段仍是 BROM/Preloader → JUMP_DA 没生效（DA 没起来）；
    //   · 什么都没有                       → 设备掉线 / 还没重新枚举。
    // 三种情况都不能拿旧通道继续跑 DA2 —— 那必然是一次注定超时的握手（缺陷 ②）。
    bool oldPortStillBrom = false;
    for (const MtkUsbDevice& device : scanMtkDevices()) {
        if (device.comPort.compare(oldPort, Qt::CaseInsensitive) != 0) continue;
        if (device.stage == DeviceStage::Brom || device.stage == DeviceStage::Preloader) {
            oldPortStillBrom = true;
            break;
        }
    }
    // USB 通道的会话没有口号可比，那句话对它没意义；此时给 USB 专属的判据。
    if (wasUsb && oldPort.isEmpty()) {
        if (error) {
            *error = QStringLiteral("跳转 DA 后没有等到 DA 设备（PID 0x2001）：libusb 侧没看到它，"
                                    "说明设备掉线或驱动重新绑定失败。请重新插拔进入 BROM 后重试");
        }
        return false;
    }
    if (error) {
        if (sawDaWithoutPort) {
            *error = QStringLiteral("设备已进入 DA（PID 0x2001）但没有分到 COM 口：请检查"
                                    "MTK USB 驱动（设备管理器里不应有感叹号）后重新插拔重试");
        } else if (oldPortStillBrom) {
            *error = QStringLiteral("跳转 DA 后没有等到 DA 口（PID 0x2001）。请重新插拔进入 BROM 后重试");
        } else {
            *error = QStringLiteral("跳转 DA 后没有等到 DA 口（PID 0x2001），原口 %1 上也没有 DA 设备。"
                                    "请重新插拔进入 BROM 后重试")
                         .arg(oldPort);
        }
    }
    return false;
}

bool MtkDeviceSession::pickDaEntry(const QString& daPath, QVector<DaEntry>* entries,
                                  const DaEntry** entry, QString* error)
{
    if (entries) entries->clear();
    if (entry) *entry = nullptr;
    if (!entries) {
        if (error) *error = QStringLiteral("选 DA 条目：输出容器为空");
        return false;
    }

    QVector<DaEntry> parsed;
    QString parseError;
    if (!DaFile::parse(daPath, &parsed, &parseError)) {
        if (error) *error = QStringLiteral("解析 DA 文件失败：%1").arg(parseError);
        return false;
    }
    QString why;
    const DaEntry* picked = DaFile::pickForHwCode(parsed, m_hwCode, &why);
    if (!picked) {
        if (error) *error = QStringLiteral("找不到匹配的 DA 条目：%1").arg(why);
        return false;
    }
    // 🔴 先算出**下标**再 move：move 之后 parsed 已空，拿它的 constData() 去减就是
    //    未定义行为。选中条目也不一定是第 0 条（文件里可能有多个 SoC 的条目）。
    const int pickedIndex = static_cast<int>(picked - parsed.constData());
    if (pickedIndex < 0 || pickedIndex >= parsed.size()) {
        if (error) *error = QStringLiteral("选 DA 条目：内部下标越界");
        return false;
    }
    const DaEntry& chosen = parsed.at(pickedIndex);
    const DaRegion* da1 = chosen.da1();
    const DaRegion* da2 = chosen.da2();
    if (!da1 || !da2) {
        if (error) *error = QStringLiteral("DA 条目缺少 region[1]/region[2]（DA1/DA2）");
        return false;
    }
    log(QStringLiteral("info"),
        QStringLiteral("选用 DA 条目 hw=0x%1 hwver=0x%2 swver=0x%3（DA1 @0x%4 / DA2 @0x%5）%6")
            .arg(chosen.hwCode, 4, 16, QLatin1Char('0'))
            .arg(chosen.hwVersion, 4, 16, QLatin1Char('0'))
            .arg(chosen.swVersion, 4, 16, QLatin1Char('0'))
            .arg(da1->startAddr, 8, 16, QLatin1Char('0'))
            .arg(da2->startAddr, 8, 16, QLatin1Char('0'))
            .arg(chosen.v6 ? QStringLiteral(" [v6]") : QString()));

    // 整个 vector 交给调用方持有，entry 指向它内部的元素 —— 这样生命周期对得上。
    *entries = std::move(parsed);
    if (entry) *entry = &entries->at(pickedIndex);
    return true;
}

bool MtkDeviceSession::uploadDa1AndJump(const QString& daPath, const DaEntry& entry, QString* error)
{
    // 只读预诊断：目标配置位（GET_TARGET_CONFIG，0xD8）。失败不致命——
    // 老 BROM 可能不支持此命令，刷机继续；真正由它拦住的，是「SLA 置位却
    // 没有签名 DA」这种场景：与其让用户等到 SEND_DA 报 0x1D0D 再满头问号，
    // 不如在这里先说出来。
    uint32_t targetConfig = 0;
    uint16_t targetStatus = 0;
    QString tcError;
    if (m_brom->getTargetConfig(&targetConfig, &targetStatus, &tcError)) {
        QStringList bits;
        if (targetConfig & 0x00000001) bits << QStringLiteral("SBC");
        if (targetConfig & 0x00000002) bits << QStringLiteral("SLA");
        if (targetConfig & 0x00000004) bits << QStringLiteral("DAA");
        if (targetConfig & 0x00000008) bits << QStringLiteral("EPP");
        if (targetConfig & 0x00000010) bits << QStringLiteral("CERT");
        if (targetConfig & 0x00000020) bits << QStringLiteral("MEMREAD");
        if (targetConfig & 0x00000040) bits << QStringLiteral("MEMWRITE");
        if (targetConfig & 0x00000080) bits << QStringLiteral("CMD_C8");
        log(QStringLiteral("info"),
            QStringLiteral("目标配置 = 0x%1（%2）")
                .arg(targetConfig, 8, 16, QLatin1Char('0'))
                .arg(bits.isEmpty() ? QStringLiteral("无安全限制") : bits.join(QStringLiteral("+"))));
        if (targetConfig & 0x00000002) {
            log(QStringLiteral("warning"),
                QStringLiteral("设备报告 SLA 已启用 —— 本实现不执行 SLA 签名前置。"
                               "若 SEND_DA 阶段失败并返回 0x1D0D，即为此因；"
                               "需要带签名的 DA 或已解锁（消除 SLA）的设备"));
        }
        if (targetConfig & 0x00000004) {
            log(QStringLiteral("warning"),
                QStringLiteral("设备报告 DAA（设备认证）已启用 —— 未认证的 DA 会被拒绝"));
        }
    } else {
        log(QStringLiteral("info"),
            QStringLiteral("目标配置读取失败（不影响刷机）：%1").arg(tcError));
    }

    const DaRegion* da1 = entry.da1();
    if (!da1) {
        if (error) *error = QStringLiteral("DA 条目缺少 region[1]（DA1）");
        return false;
    }

    QByteArray da1Data;
    QString regionError;
    if (!DaFile::readRegion(daPath, *da1, &da1Data, &regionError)) {
        if (error) *error = QStringLiteral("读取 DA1 失败：%1").arg(regionError);
        return false;
    }
    if (!m_brom->sendDa(da1->startAddr, da1Data, da1->sigLen, error)) return false;
    if (!m_brom->jumpDa(da1->startAddr, error)) return false;

    // JUMP_DA 之后设备会以 PID 0x2001 重新枚举 —— 换口号是两条 DA 路径共有的。
    return reopenDaTransport(error);
}

bool MtkDeviceSession::bootDa(const QString& daPath, const QString& preloaderPath, QString* error)
{
    if (!m_brom) {
        if (error) *error = QStringLiteral("BROM 会话不存在");
        return false;
    }
    if (cancelled()) {
        if (error) *error = QStringLiteral("已取消");
        return false;
    }
    if (daReady()) return true;
    if (m_xflash) {
        // 🔴 这里**必须**硬失败，不能"再试一次"：一旦 JUMP_DA 成功，原来的 BROM
        //    RAW 通道就已经交给了设备侧的 DA，主机侧那条 transport 的帧边界不再
        //    可信（SEND_DA/JUMP_DA 之后设备会重新枚举，旧句柄指向的实例已消失）。
        //    在上面重跑 handshakeStage2/BOOT_TO，实际是把命令写进一个没人读的
        //    端口 —— 只会换来"等待 DA 就绪超时"这种查不出原因的报错。
        //    正确恢复路径是让 worker 丢掉这个会话、重新发现端口、从 BROM 重来。
        if (error) {
            *error = QStringLiteral("DA 会话已失效且原 BROM 通道不可复用：请把设备重新插拔回 BROM"
                                    "（关机后按住音量键插入），再重新连接");
        }
        return false;
    }

    // ① 解析 DA 文件并选条目（与 bootDaXml 共用）
    QVector<DaEntry> entries;
    const DaEntry* entry = nullptr;
    if (!pickDaEntry(daPath, &entries, &entry, error)) return false;
    const DaRegion* da1 = entry->da1();
    const DaRegion* da2 = entry->da2();
    if (!da1 || !da2) { // pickDaEntry 已校验过，这里只是取出来用
        if (error) *error = QStringLiteral("DA 条目缺少 region[1]/region[2]（DA1/DA2）");
        return false;
    }

    // ② 读 DA1 并上传 + 跳转 + 换到 DA 口（与 bootDaXml 共用）
    // 🔴 BootAttempt 必须在**这里**创建而不是在 uploadDa1AndJump 里：它要覆盖到
    //    后面 waitDaReady / handshakeStage2 / BOOT_TO 的每一条失败路径。放进被调
    //    函数里，一旦它顺利返回，后半段的失败就没有人清理 BROM 了 —— 之后
    //    worker 会拿着一个"xflash 非空且看似可用"的会话继续跑。
    BootAttempt attempt(m_xflash, m_xml, m_brom);
    if (!uploadDa1AndJump(daPath, *entry, error)) return false;

    // ③ DA2 握手（XFlash 二进制路径）
    m_xflash = new XflashSession(m_brom->transport(), this);
    m_xflash->setCancelFn(m_cancel);
    m_xflash->setProgressFn([this](qint64 done, qint64 total) {
        emit progressChanged(done, total);
        if (m_progress) m_progress(done, total);
    });
    QObject::connect(m_xflash, &XflashSession::logLine, this, &MtkDeviceSession::logLine);

    if (!m_xflash->waitDaReady(error)) return false;
    if (!m_xflash->handshakeStage2(error)) return false;

    // ④ connection agent：BROM 起 DA 时需要 DRAM 参数
    QString agent;
    if (m_xflash->getConnectionAgent(&agent, error)) {
        log(QStringLiteral("info"), QStringLiteral("DA 连接代理：%1").arg(agent.isEmpty() ? QStringLiteral("(空)") : agent));
        if (agent == QStringLiteral("brom")) {
            QByteArray emi;
            if (!preloaderPath.isEmpty()) {
                QFile file(preloaderPath);
                if (file.open(QIODevice::ReadOnly)) {
                    emi = extractEmiFromPreloader(file.readAll());
                    file.close();
                }
            }
            if (!emi.isEmpty()) {
                if (!m_xflash->sendEmi(emi, error)) return false;
            } else {
                log(QStringLiteral("warning"),
                    QStringLiteral("该平台需要 EMI（DRAM 参数），但没从 preloader 里抠出来 —— "
                                   "请在 scatter 里为 PRELOADER 分区指上正确的 preloader 镜像后重试"));
            }
        }
    } else {
        return false;
    }

    // ⑥ 读 DA2 并 BOOT_TO（尾部署名要去掉，参考实现 daconfig.da2 同口径）
    QByteArray da2Data;
    QString regionError;
    if (!DaFile::readRegion(daPath, *da2, &da2Data, &regionError)) {
        if (error) *error = QStringLiteral("读取 DA2 失败：%1").arg(regionError);
        return false;
    }
    if (da2->sigLen > 0 && static_cast<quint64>(da2->sigLen) < static_cast<quint64>(da2Data.size())) {
        da2Data.chop(static_cast<int>(da2->sigLen));
    }
    log(QStringLiteral("info"),
        QStringLiteral("正在引导 DA2（%1 字节 → 0x%2）").arg(da2Data.size()).arg(da2->startAddr, 8, 16, QLatin1Char('0')));
    if (!m_xflash->bootTo(da2->startAddr, da2Data, 500, error)) return false;

    // ⑦ SLA 状态
    bool sla = false;
    if (m_xflash->slaEnabledStatus(&sla, nullptr) && sla) {
        log(QStringLiteral("warning"),
            QStringLiteral("设备报告 DA SLA 已启用 —— 本实现不执行 SLA 签名握手，"
                           "若后续读写返回 Security 域错误，即为此因，需换用已解锁/免 SLA 的 DA"));
    }

    if (!m_xflash->setResetKey(0x68, error)) return false;     // 默认复位键
    if (!m_xflash->setChecksumLevel(0x0, error)) return false; // 与原实现相同的校验级别

    QString daVersion;
    if (!m_xflash->getDaVersion(&daVersion, error)) return false;
    if (!daVersion.isEmpty()) {
        log(QStringLiteral("info"), QStringLiteral("DA 版本：%1").arg(daVersion));
    }
    if (cancelled()) {
        if (error) *error = QStringLiteral("已取消");
        return false;
    }
    m_daReady = true;
    attempt.complete = true;
    log(QStringLiteral("success"), QStringLiteral("DA 已就绪，可以开始刷写 / 读回"));
    return true;
}

bool MtkDeviceSession::bootDaXml(const QString& daPath, const QString& preloaderPath,
                                 QString* error)
{
    if (error) error->clear();
    if (!m_brom) {
        if (error) *error = QStringLiteral("BROM 会话不存在");
        return false;
    }
    if (cancelled()) {
        if (error) *error = QStringLiteral("已取消");
        return false;
    }
    // XML DA 路径不从 preloader 抠 EMI：SET-RUNTIME-PARAMETER 的
    // initialize_dram=YES 指示 DA 自行完成 DRAM 初始化（文本 DA 与 XFlash 的
    // 「agent == brom 才需要 EMI」口径不同，preloader 参数未用上）。
    Q_UNUSED(preloaderPath)
    // 两条 DA 通道互斥：已经有一条活着的会话时不能再引导第二条 ——
    // 它们共用同一条 transport，交错发两类命令会把设备侧的协议状态搞乱。
    if (m_xflash || m_xml) {
        if (error) {
            *error = QStringLiteral("已存在 DA 会话（%1）：同一台设备只能有一条 DA 通道，"
                                    "请先断开重连再切换到另一种形态")
                         .arg(m_xflash ? QStringLiteral("XFlash") : QStringLiteral("XML"));
        }
        return false;
    }

    // ① + ②：解析 DA、选条目、上传 DA1、JUMP_DA、换到 DA 口。
    // 这一段两条路径逐字节相同 —— XML DA 与 XFlash DA 共用同一套 DA 文件格式与
    // BROM 侧引导流程，分歧只出现在"DA 起来之后用什么线协议说话"。
    QVector<DaEntry> entries;
    const DaEntry* entry = nullptr;
    if (!pickDaEntry(daPath, &entries, &entry, error)) return false;

    BootAttempt attempt(m_xflash, m_xml, m_brom);
    if (!uploadDa1AndJump(daPath, *entry, error)) return false;

    // ────────────────────────────────────────────────────────────────────────
    //  ③ 文本 DA 的上线流程（协议事实，独立实现，无代码移植）：
    //
    //    DA → 主机：`CMD:START` 上线宣告帧（对应 XFlash 路径的 1 字节 0xC0）
    //    主机 → ACK
    //    主机 → `CMD:SET-RUNTIME-PARAMETER`（<version>1.1</version>；
    //           initialize_dram=YES —— DRAM 交给 DA 自己初始化，不从 preloader
    //           抠 EMI，这与 XFlash 的 agent=="brom" 分支不同）
    //    主机 → `CMD:HOST-SUPPORTED-COMMANDS`（host_capability，阶段一 / 阶段二共用同一串）
    //    主机 → `CMD:NOTIFY-INIT-HW`
    //    主机 → `CMD:SET-HOST-INFO`（<info>YYYYMMDDTHHMMSS</info>）
    //    以上每条命令的应答按 "OK → CMD:END → ACK → CMD:START → ACK" 完整消费，
    //    见 XmlDa::run()。
    //
    //    每条命令之间多出的两帧必须由主机逐一 ACK —— 不 ACK，DA 的命令上下文不复位，
    //    后面的帧会整体错位。
    // ────────────────────────────────────────────────────────────────────────
    m_xml = new XmlSession(m_brom->transport(), this);
    m_xml->setCancelFn(m_cancel);
    QObject::connect(m_xml, &XmlSession::logLine, this, &MtkDeviceSession::logLine);

    XmlDa xml(m_xml);
    QObject::connect(&xml, &XmlDa::logLine, this, &MtkDeviceSession::logLine);

    QString announcement;
    if (!xml.waitForStartAnnouncement(&announcement, error)) return false;
    log(QStringLiteral("info"),
        QStringLiteral("文本 DA 上线宣告：%1").arg(announcement.left(160)));

    if (!xml.setRuntimeParameter(/*initializeDram=*/true, error)) return false;
    const QString capability = XmlDa::xmlHostCapability();
    if (!xml.announceHostCapabilities(capability, error)) return false;
    if (!xml.notifyInitHw(error)) return false;
    if (!xml.setHostInfo(QDateTime::currentDateTime().toString(QStringLiteral("yyyyMMddTHHmmss")),
                         error)) {
        return false;
    }

    // ④ 读 DA2、裁掉尾部签名（与 XFlash 路径同一套口径）
    const DaRegion* da2 = entry->da2();
    if (!da2) {
        if (error) *error = QStringLiteral("DA 条目缺少 region[2]（DA2）");
        return false;
    }
    QByteArray da2Data;
    QString regionError;
    if (!DaFile::readRegion(daPath, *da2, &da2Data, &regionError)) {
        if (error) *error = QStringLiteral("读取 DA2 失败：%1").arg(regionError);
        return false;
    }
    if (da2->sigLen > 0 && static_cast<quint64>(da2->sigLen) < static_cast<quint64>(da2Data.size())) {
        da2Data.chop(static_cast<int>(da2->sigLen));
    }
    log(QStringLiteral("info"),
        QStringLiteral("正在引导 DA2（%1 字节 → 0x%2）")
            .arg(da2Data.size()).arg(da2->startAddr, 8, 16, QLatin1Char('0')));
    if (!xml.bootToXml(da2->startAddr, da2Data, error)) return false;

    // ⑤ stage-2 会话初始化（与 stage-1 后半段同一串）
    if (!xml.announceHostCapabilities(capability, error)) return false;
    if (!xml.notifyInitHw(error)) return false;
    // 说明：CAN-HIGHER-USB-SPEED 询问与 SLA 签名前置检查按参考实现属可选项，
    // 本实现不做 —— 本实现不执行 SLA 握手（见 XFlash 路径的 slaEnabledStatus 警告）；
    // USB 速率保持现状，不影响协议正确性。

    if (cancelled()) {
        if (error) *error = QStringLiteral("已取消");
        return false;
    }
    m_daReady = true;
    attempt.complete = true;
    log(QStringLiteral("success"), QStringLiteral("XML DA 已就绪，可以开始刷写 / 读回"));
    return true;
}

} // namespace kc::mtk

