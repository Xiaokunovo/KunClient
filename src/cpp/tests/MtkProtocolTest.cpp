// ─────────────────────────────────────────────────────────────────────────────
//  MtkProtocolTest — MTK 协议层单测（BROM 回显 / DA 文件 / XFlash 包格式）
//
//  本机没有 MTK 真机，所以这里接一个**假设备**（MockMtkDevice）：它按真协议
//  逐字节应答（回显取反握手、大端字段、XFlash 12 字节包头、错误码…），
//  从而把「线格式实现」测穿 —— 这比"编译通过"强得多，也是能在这个环境下
//  拿到的最高强度验证。真机联调时若失败，先看这里哪条假设不成立。
//
//  覆盖：
//   ① 握手：正确回显 → 成功；错误回显 → 失败；
//   ② GET_HW_CODE（0xFD，大端两个 u16）；
//   ③ BROM READ32/WRITE32（0xD1/0xD4 回显式）；
//   ④ SEND_DA：长度宣告 + 分块上传 + 校验和回读；SLA(0x1D0D) 要报明确错误；
//   ⑤ JUMP_DA（0xD5）+ DA 就绪字节 0xC0；
//   ⑥ DA 文件解析（合成 MTK_AllInOne_DA.bin）+ 按 hw code 选条目 + 取 region；
//   ⑦ XFlash：SYNC / SETUP_ENV / SETUP_HW_INIT / GET_CONNECTION_AGENT /
//      GET_PACKET_LENGTH / WRITE_DATA / READ_DATA / FORMAT / BOOT_TO；
//   ⑧ scatter region → (DaStorage, parttype) 映射。
//   ⑲ XML（文本）DA 会话：命令帧 / 应答帧 / 字段提取 / 结果判定 / 失效口径；
//   ⑳ XML DA 高层封装：命令拼装 / 存储名 / 读写数据帧流程；
//   ㉑ XML DA 启动链路：上线宣告（CMD:START）/ stage-1 会话初始化帧序 / BOOT-TO stage-2。
// ─────────────────────────────────────────────────────────────────────────────

#include "kc/mtk/MtkBrom.h"
#include "kc/mtk/MtkTransport.h"
#include "kc/mtk/MtkDaFile.h"
#include "kc/mtk/MtkDaPatch.h"
#include "kc/mtk/MtkSla.h"
#include "kc/mtk/MtkTypes.h"
#include "kc/security/Digest.h"
#include "kc/mtk/MtkXflash.h"
#include "kc/mtk/MtkXmlDa.h"
#include "kc/mtk/MtkXmlSession.h"

#include <QBuffer>
#include <QCoreApplication>
#include <QDir>
#include <QFile>
#include <QHash>
#include <QSet>
#include <QStringList>
#include <QtEndian>

#include <cstdio>
#include <cstring>
#include <functional>
#include <limits>

namespace {

int g_pass = 0;
int g_fail = 0;

/// 假设备（MockMtkDevice）是**栈对象** → 会话必须只"借用"它。
/// 用默认的 Ownership::Own 会让 ~BromSession() 去 delete 一个栈指针 → 直接崩。
constexpr auto kBorrow = kc::mtk::BromSession::Ownership::Borrow;

void check(bool ok, const QString& what)
{
    if (ok) {
        ++g_pass;
    } else {
        ++g_fail;
        // 注意：不能用 qPrintable()（= toLocal8Bit，中文 Windows 下转 GBK，
        // 而这里控制台是 UTF-8 → 全变乱码）。统一走 toUtf8()。
        std::printf("  [FAIL] %s\n", what.toUtf8().constData());
    }
}

void checkEq(qint64 got, qint64 want, const QString& what)
{
    check(got == want, QStringLiteral("%1（期望 %2 / 实得 %3）").arg(what).arg(want).arg(got));
}

/// 先执行、再用**它自己**写出的 error 组消息。
/// 🔴 不能写成 `check(fn(&error), QStringLiteral("…（%1）").arg(error))`：
///    实参在调用 check 之前就求值完了，读到的永远是上一次的 error（通常为空），
///    于是真正的失败原因被吃掉 —— 本文件就因此把 root cause 藏了两轮。
template <typename Fn>
void checkCall(Fn&& fn, const QString& what, const QString& error)
{
    if (fn()) {
        ++g_pass;
        return;
    }
    ++g_fail;
    std::printf("  [FAIL] %s%s%s\n", what.toUtf8().constData(),
                error.isEmpty() ? "" : "：", error.toUtf8().constData());
}

QByteArray be32(uint32_t v)
{
    QByteArray b(4, '\0');
    qToBigEndian<uint32_t>(v, b.data());
    return b;
}

QByteArray le32(uint32_t v)
{
    QByteArray b(4, '\0');
    qToLittleEndian<uint32_t>(v, b.data());
    return b;
}

uint32_t rdLe32(const char* p) { return qFromLittleEndian<uint32_t>(p); }

// ═════════════════════════════════════════════════════════════════════════════
//  假 MTK 设备
// ═════════════════════════════════════════════════════════════════════════════
class MockMtkDevice : public kc::mtk::ITransport {
public:
    // ── 可配置行为 ──────────────────────────────────────────────────────
    uint16_t hwCode = 0x6768;
    uint16_t hwVersion = 0x8A00;
    bool handshakeEchoBad = false;
    bool slaRequired = false;
    QString agent = QStringLiteral("brom");
    bool emiOk = true;
    bool da2BootOk = true;
    uint32_t writePacketLen = 0x10000;
    uint32_t readPacketLen = 0x10000;
    bool formatOk = true;
    // 存储类型探测：不少 DA 构建把 GET_UFS_INFO / GET_EMMC_INFO 裁掉了。
    // 关掉任意一个 → 该子命令被**干净拒绝**（只回一个非 0 status，无数据包、无收尾
    // status），这正是真机"问不出来"的线时序，也是 queryDevCtrlQuiet 要处理的路径。
    bool ufsInfoImplemented = true;
    bool emmcInfoImplemented = true;
    /// 试读反证用：这些 parttype 上的 READ_DATA 会被**干净拒绝**
    /// （只回一个非 0 status，不吐数据包）—— 这正是真机上"存储类型选错"的表现。
    /// 用它就能验证「先试 UFS（parttype=3）再试 eMMC（8）」这条路径。
    QSet<uint32_t> rejectedReadPartTypes;
    /// 所有 READ_DATA 都拒绝：用于验证"两条路都试过还是失败"时的兜底文案。
    bool rejectAllReads = false;
    /// GET_TARGET_CONFIG（0xD8）假设备应答：默认无安全限制（0）；置位 SBC(0x1) /
    /// SLA(0x2) / DAA(0x4) 模拟锁机设备。targetConfigEnabled=false 时设备对
    /// 0xD8 保持沉默（模拟老 BROM 不支持该命令）。
    uint32_t targetConfig = 0;
    uint16_t targetConfigStatus = 0;
    bool targetConfigEnabled = true;

    // ── 观测 ────────────────────────────────────────────────────────────
    QHash<uint32_t, QByteArray> memory;     // BROM READ32/WRITE32 的内存模型
    QByteArray daReceived;                  // 收到的 DA1 数据
    QByteArray emiReceived;
    QByteArray da2Received;
    QHash<uint64_t, QByteArray> flash;      // DA 写入的"存储"，不截断高地址
    QHash<uint64_t, QString> flashTarget;   // addr → "storage/parttype"
    QVector<QByteArray> storageParams;     // 原始线格式，供独立的固定字节断言
    QVector<QByteArray> packets;
    int slaStatusReplies = 0;
    int formatCalls = 0;
    int m_badChecksums = 0;

    // ── ITransport ──────────────────────────────────────────────────────
    bool write(const QByteArray& data) override
    {
        if (data.isEmpty()) return true; // flush 空写
        m_in += data;
        pump();
        return true;
    }

    QByteArray readExact(int bytes, int timeoutMs) override
    {
        Q_UNUSED(timeoutMs)
        if (bytes <= 0) return QByteArray();
        if (m_out.size() < bytes) {
            // 设备侧没准备好这么多数据 → 交还已有的（协议层会据长度判失败，
            // 从而把"脚本与实现不匹配"暴露出来，而不是悄悄挂住）。
            const QByteArray partial = m_out;
            m_out.clear();
            return partial;
        }
        const QByteArray out = m_out.left(bytes);
        m_out.remove(0, bytes);
        return out;
    }

    bool isOpen() const override { return true; }
    QString lastError() const override { return QString(); }
    int maxWritePacket() const override { return 0x400; }

private:
    QByteArray m_in;
    QByteArray m_out;

    // ── BROM 状态机 ─────────────────────────────────────────────────────
    enum class St {
        Handshake,       // 逐字节回显取反
        Cmd,             // 等命令字节
        HwCodeData,      // 等 4 字节 GET_HW_CODE 应答
        TargetConfigData,// 发 6 字节 GET_TARGET_CONFIG 应答
        SendDaAddr,
        SendDaLen,
        SendDaSig,
        SendDaData,
        JumpDaAddr,
        Read32Addr,
        Read32Count,
        Read32Data,
        Write32Addr,
        Write32Count,
        Write32Data,
        DaMode,          // 已跳转 DA，改走 12 字节包头
    };
    St m_st = St::Handshake;
    int m_hsIndex = 0;
    uint32_t m_len = 0;      // SEND_DA 宣告的长度
    uint32_t m_count = 0;    // READ32/WRITE32 字数
    uint32_t m_addr = 0;
    int m_dataSeen = 0;
    QVector<uint32_t> m_pendingValues;

    // ── DA(XFlash) 状态 ─────────────────────────────────────────────────
    //  参考实现的"期望脚本"：每个命令之后跟什么包、每个包要不要回 status，
    //  都是固定的。假设备照这张表走，才能与真机行为同构。
    enum class Pkt { None, ParamOfCmd, BootParam, BootData, AfterGetData };
    Pkt m_expect = Pkt::None;
    uint32_t m_curCmd = 0;
    int m_paramIndex = 0;
    uint64_t m_curDataAddr = 0;
    quint64 m_curDataSize = 0;
    QByteArray m_curData;
    uint16_t m_curChunkChecksum = 0;
    int m_expectedAcks = 0;
    // send_emi 的两段式状态
    uint32_t m_emiLen = 0;
    bool m_emiLenSeen = false;
    QByteArray m_emiBuf;

    void emitBytes(const QByteArray& data) { m_out += data; }

    void emitStatus(uint32_t value)
    {
        QByteArray h(12, '\0');
        qToLittleEndian<uint32_t>(kc::mtk::kXflashMagic, h.data() + 0);
        qToLittleEndian<uint32_t>(1, h.data() + 4);
        qToLittleEndian<uint32_t>(4, h.data() + 8);
        emitBytes(h);
        emitBytes(le32(value));
    }

    void emitDataPacket(const QByteArray& payload)
    {
        QByteArray h(12, '\0');
        qToLittleEndian<uint32_t>(kc::mtk::kXflashMagic, h.data() + 0);
        qToLittleEndian<uint32_t>(1, h.data() + 4);
        qToLittleEndian<uint32_t>(static_cast<uint32_t>(payload.size()), h.data() + 8);
        emitBytes(h);
        emitBytes(payload);
    }

    // ─────────────────────────────────────────────────────────────────────
    void pump()
    {
        bool progress = true;
        while (progress) {
            progress = false;
            progress = m_st == St::DaMode ? pumpDa() : pumpBrom();
        }
    }

    bool pumpBrom()
    {
        switch (m_st) {
        case St::Handshake: {
            if (m_in.isEmpty()) return false;
            const uint8_t byte = static_cast<uint8_t>(m_in.at(0));
            const uint8_t want = kc::mtk::kBromHandshakeBytes[m_hsIndex];
            if (byte == want) {
                // 🔴 正确回显 = ~want；"坏回显"必须真的不等于它。
                //    （曾经写成 want ^ 0xFF —— 那和 ~want & 0xFF 是同一个值，
                //      于是"坏设备"表现得和好设备一模一样，握手照样成功。）
                emitBytes(QByteArray(1, static_cast<char>(
                                        handshakeEchoBad ? want
                                                         : static_cast<uint8_t>(~want & 0xFF))));
                ++m_hsIndex;
                m_in.remove(0, 1);
                if (m_hsIndex >= kc::mtk::kBromHandshakeLen) m_st = St::Cmd;
                return true;
            }
            // 不对齐 → 从第一个字节重来（真机行为）
            m_hsIndex = 0;
            m_in.remove(0, 1);
            return true;
        }
        case St::Cmd: {
            if (m_in.isEmpty()) return false;
            const uint8_t cmd = static_cast<uint8_t>(m_in.at(0));
            m_in.remove(0, 1);
            emitBytes(QByteArray(1, static_cast<char>(cmd))); // 回显命令字节
            switch (cmd) {
            case kc::mtk::kCmdGetHwCode: m_st = St::HwCodeData; break;
            case kc::mtk::kCmdGetTargetConfig:
                if (!targetConfigEnabled) return true; // 老 BROM：吞掉 0xD8，不应答
                m_st = St::TargetConfigData; break;
            case kc::mtk::kCmdSendDa:    m_st = St::SendDaAddr; break;
            case kc::mtk::kCmdJumpDa:    m_st = St::JumpDaAddr; break;
            case kc::mtk::kCmdRead32:    m_st = St::Read32Addr; break;
            case kc::mtk::kCmdWrite32:   m_st = St::Write32Addr; break;
            default:                     m_st = St::Cmd; break;
            }
            return true;
        }
        case St::HwCodeData: {
            // 真机在回显 0xFD 之后**直接**给 4 字节（rdword = 4 字节大端，无长度前缀），
            // 所以这里不能等 host 再发东西，否则永远不推进。
            QByteArray payload(4, '\0');
            qToBigEndian<uint16_t>(hwCode, payload.data());
            qToBigEndian<uint16_t>(hwVersion, payload.data() + 2);
            emitBytes(payload);
            m_st = St::Cmd;
            return true;
        }
        case St::TargetConfigData: {
            // GET_TARGET_CONFIG：大端 4 字节配置 + 大端 2 字节状态
            QByteArray payload(6, '\0');
            qToBigEndian<uint32_t>(targetConfig, payload.data());
            qToBigEndian<uint16_t>(targetConfigStatus, payload.data() + 4);
            emitBytes(payload);
            m_st = St::Cmd;
            return true;
        }
        case St::SendDaAddr: {
            if (m_in.size() < 4) return false;
            m_addr = qFromBigEndian<uint32_t>(m_in.constData());
            emitBytes(be32(m_addr)); // 回显
            m_in.remove(0, 4);
            m_st = St::SendDaLen;
            return true;
        }
        case St::SendDaLen: {
            if (m_in.size() < 4) return false;
            m_len = qFromBigEndian<uint32_t>(m_in.constData());
            emitBytes(be32(m_len));
            m_in.remove(0, 4);
            m_st = St::SendDaSig;
            return true;
        }
        case St::SendDaSig: {
            if (m_in.size() < 4) return false;
            const uint32_t sigLen = qFromBigEndian<uint32_t>(m_in.constData());
            emitBytes(be32(sigLen));
            m_in.remove(0, 4);
            if (slaRequired) {
                QByteArray s(2, '\0');
                qToBigEndian<uint16_t>(kc::mtk::kStatusSlaRequired, s.data());
                emitBytes(s);
                m_st = St::Cmd;
            } else {
                QByteArray s(2, '\0'); // status = 0
                emitBytes(s);
                m_dataSeen = 0;
                daReceived.clear();
                m_st = St::SendDaData;
            }
            return true;
        }
        case St::SendDaData: {
            const int want = static_cast<int>(m_len) - m_dataSeen;
            if (want <= 0) return false;
            const int take = qMin(want, m_in.size());
            if (take <= 0) return false;
            daReceived.append(m_in.constData(), take);
            m_dataSeen += take;
            m_in.remove(0, take);
            if (m_dataSeen >= static_cast<int>(m_len)) {
                const uint16_t chk = kc::mtk::BromSession::daChecksum(daReceived);
                QByteArray tail(4, '\0');
                qToBigEndian<uint16_t>(chk, tail.data());
                qToBigEndian<uint16_t>(0, tail.data() + 2); // status
                emitBytes(tail);
                m_st = St::Cmd;
            }
            return true;
        }
        case St::JumpDaAddr: {
            if (m_in.size() < 4) return false;
            const uint32_t addr = qFromBigEndian<uint32_t>(m_in.constData());
            m_in.remove(0, 4);
            emitBytes(be32(addr));                      // rdword 必须回显 addr
            QByteArray s(2, '\0');                 // rword status = 0
            emitBytes(s);
            emitBytes(QByteArray(1, static_cast<char>(kc::mtk::kDaReadyByte))); // DA 起来后的 0xC0
            m_st = St::DaMode;
            return true;
        }
        case St::Read32Addr: {
            if (m_in.size() < 4) return false;
            m_addr = qFromBigEndian<uint32_t>(m_in.constData());
            emitBytes(be32(m_addr));
            m_in.remove(0, 4);
            m_st = St::Read32Count;
            return true;
        }
        case St::Read32Count: {
            if (m_in.size() < 4) return false;
            m_count = qFromBigEndian<uint32_t>(m_in.constData());
            emitBytes(be32(m_count));
            m_in.remove(0, 4);
            QByteArray s(2, '\0');
            emitBytes(s); // status <= 0xFF
            const QByteArray mem = memory.value(m_addr);
            for (uint32_t i = 0; i < m_count; ++i) {
                const QByteArray word = mem.mid(static_cast<int>(i) * 4, 4);
                emitBytes(word.size() == 4 ? word : QByteArray(4, '\0'));
            }
            emitBytes(QByteArray(2, '\0')); // tail status
            m_st = St::Cmd;
            return true;
        }
        case St::Write32Addr: {
            if (m_in.size() < 4) return false;
            m_addr = qFromBigEndian<uint32_t>(m_in.constData());
            emitBytes(be32(m_addr));
            m_in.remove(0, 4);
            m_st = St::Write32Count;
            return true;
        }
        case St::Write32Count: {
            if (m_in.size() < 4) return false;
            m_count = qFromBigEndian<uint32_t>(m_in.constData());
            emitBytes(be32(m_count));
            m_in.remove(0, 4);
            QByteArray s(2, '\0');
            emitBytes(s); // status <= 3 → host 继续发数据
            m_pendingValues.clear();
            m_st = St::Write32Data;
            return true;
        }
        case St::Write32Data: {
            if (static_cast<uint32_t>(m_pendingValues.size()) < m_count) {
                if (m_in.size() < 4) return false;
                const uint32_t value = qFromBigEndian<uint32_t>(m_in.constData());
                emitBytes(be32(value)); // 逐字回显
                m_in.remove(0, 4);
                m_pendingValues.append(value);
                if (static_cast<uint32_t>(m_pendingValues.size()) < m_count) return true;
            }
            // 🔴 线上是**大端**：参考实现 write 走 echo(pack(">I", val))，
            //    read 走 rdword()（unpack(">I"…)）。内存模型必须存线上字节，
            //    曾经存成小端 → 读回来全字节反序 → "读写往返一致" 失败。
            QByteArray mem;
            for (uint32_t v : m_pendingValues) {
                mem += be32(v);
            }
            memory.insert(m_addr, mem);
            emitBytes(QByteArray(2, '\0')); // tail status
            m_st = St::Cmd;
            return true;
        }
        case St::DaMode:
            return false;
        }
        return false;
    }

    // ── DA（XFlash）包处理 ──────────────────────────────────────────────
    static bool isKnownCmd(uint32_t v)
    {
        using X = kc::mtk::XCmd;
        switch (v) {
        case static_cast<uint32_t>(X::DeviceCtrl):
        case static_cast<uint32_t>(X::BootTo):
        case static_cast<uint32_t>(X::WriteData):
        case static_cast<uint32_t>(X::ReadData):
        case static_cast<uint32_t>(X::Format):
        case static_cast<uint32_t>(X::SetupEnvironment):
        case static_cast<uint32_t>(X::SetupHwInitParams):
        case static_cast<uint32_t>(X::InitExtRam):
        case static_cast<uint32_t>(X::Shutdown):
            return true;
        default:
            break;
        }
        // 0x02xxxx / 0x04xxxx / 0x08xxxx 段 = DEVICE_CTRL 的子命令
        return (v & 0xFF0000u) == 0x020000u || (v & 0xFF0000u) == 0x040000u
               || (v & 0xFF0000u) == 0x080000u;
    }

    bool pumpDa()
    {
        if (m_in.size() < 12) return false;
        if (rdLe32(m_in.constData()) != kc::mtk::kXflashMagic) return false;
        const uint32_t length = rdLe32(m_in.constData() + 8);
        if (static_cast<uint32_t>(m_in.size()) < 12 + length) return false;

        const QByteArray payload = m_in.mid(12, static_cast<int>(length));
        packets.append(m_in.left(12 + static_cast<int>(length)));
        m_in.remove(0, 12 + static_cast<int>(length));

        // ① 读回阶段的 ack（4 字节全 0 流包）——只吃指定个数，免得把后续命令也吞了
        if (m_expectedAcks > 0 && payload.size() == 4 && rdLe32(payload.constData()) == 0) {
            --m_expectedAcks;
            return true;
        }
        // ② SYNC 流包：无应答
        if (payload.size() == 4 && rdLe32(payload.constData()) == kc::mtk::kXflashSyncSignal) {
            return true;
        }
        // ③ 命令包
        if (payload.size() == 4) {
            const uint32_t cmd = rdLe32(payload.constData());
            if (isKnownCmd(cmd)) {
                dispatch(cmd);
                return true;
            }
        }
        // ④ 其余按"期望脚本"
        switch (m_expect) {
        case Pkt::ParamOfCmd:
            handleParam(payload);
            return true;
        case Pkt::BootParam:
            m_expect = Pkt::BootData; // boot_to 的参数包不带 status
            return true;
        case Pkt::BootData:
            da2Received = payload;
            emitStatus(da2BootOk ? 0 : 0xC0070004u); // send_data 的状态
            // boot_to 在 sleep(timeout) 之后**还会再读一次** status，正常时为 SYNC_SIGNAL
            emitStatus(da2BootOk ? kc::mtk::kXflashSyncSignal : 0xC0070004u);
            m_expect = Pkt::None;
            return true;
        default:
            return true;
        }
    }

    void dispatch(uint32_t cmd)
    {
        using X = kc::mtk::XCmd;

        if (cmd == static_cast<uint32_t>(X::BootTo)) {
            m_curCmd = cmd;
            emitStatus(0);             // boot_to：xsend 之后立刻读一次 status
            m_expect = Pkt::BootParam; // 参数包本身不回 status（参考实现裸 usbwrite）
            return;
        }
        if (cmd == static_cast<uint32_t>(X::DeviceCtrl)) {
            emitStatus(0);
            m_expect = Pkt::None; // 下一个包是子命令，走 isKnownCmd 分支
            return;
        }
        // 🔴 setup_env / setup_hw_init **没有**命令级 status：
        //    参考实现是 xsend(...) 之后直接 send_param(param)，而 send_param 只在
        //    末尾读一次 status。这里多发一个 → 之后整条链全部错位一格。
        if (cmd == static_cast<uint32_t>(X::SetupEnvironment)
            || cmd == static_cast<uint32_t>(X::SetupHwInitParams)) {
            m_curCmd = cmd;
            m_paramIndex = 0;
            m_curData.clear();
            m_expect = Pkt::ParamOfCmd;
            return;
        }
        // 这几个在 xsend 之后**会**先读一次 status
        // （cmd_write_data / cmd_read_data / formatflash / send_emi / shutdown）
        if (cmd == static_cast<uint32_t>(X::InitExtRam)
            || cmd == static_cast<uint32_t>(X::WriteData)
            || cmd == static_cast<uint32_t>(X::ReadData)
            || cmd == static_cast<uint32_t>(X::Format)
            || cmd == static_cast<uint32_t>(X::Shutdown)) {
            m_curCmd = cmd;
            m_paramIndex = 0;
            m_curData.clear();
            m_emiLenSeen = false;
            m_emiBuf.clear();
            emitStatus(0); // 命令本身的 status（参考实现紧跟着就读一次）
            m_expect = Pkt::ParamOfCmd;
            return;
        }

        // 子命令（0x02xxxx / 0x04xxxx / 0x08xxxx）——都是 send_devctrl 的第二段：
        // 先一次子命令 status，再按参数分岔。
        const uint32_t group = cmd & 0xFF0000u;
        // 🔴 未实现的查询命令：真机的拒绝口径是「DEVICE_CTRL 的 status=0 →
        //    子命令自己的 status 非 0」，之后**既没有数据包也没有收尾 status**。
        //    必须照这个口径回，否则 queryDevCtrlQuiet 会去读一个永远不来的数据包，
        //    把"探测失败"错测成"帧错位"。
        const bool infoUnimplemented =
            (cmd == static_cast<uint32_t>(X::GetUfsInfo) && !ufsInfoImplemented)
            || (cmd == static_cast<uint32_t>(X::GetEmmcInfo) && !emmcInfoImplemented);
        if (infoUnimplemented) {
            emitStatus(0xC0040051u);
            return;
        }
        emitStatus(0);
        m_expect = Pkt::None;
        if (group == 0x040000u) {
            // GET_* → 回一个数据包，**调用方读完数据包后还会再读一次 status**
            // （get_packet_length / get_connection_agent / get_chip_id / get_da_version 都是这个写法）
            if (cmd == static_cast<uint32_t>(X::GetConnectionAgent)) {
                emitDataPacket(agent.toLatin1());
            } else if (cmd == static_cast<uint32_t>(X::GetPacketLength)) {
                QByteArray pl(8, '\0');
                qToLittleEndian<uint32_t>(writePacketLen, pl.data());
                qToLittleEndian<uint32_t>(readPacketLen, pl.data() + 4);
                emitDataPacket(pl);
            } else if (cmd == static_cast<uint32_t>(X::GetDaVersion)) {
                emitDataPacket(QByteArray("mock-da-1.0"));
            } else {
                emitDataPacket(le32(0));
            }
            emitStatus(0);
        } else if (group == 0x020000u) {
            // SET_* → 后面跟一个 param（send_param 末尾一次 status）
            m_curCmd = cmd;
            m_paramIndex = 0;
            m_expect = Pkt::ParamOfCmd;
        } else {
            // 0x08xxxx 动作 → send_devctrl(param=None) 返回 xread()，不再读 status
            emitDataPacket(le32(0));
        }
    }

    void handleParam(const QByteArray& payload)
    {
        using X = kc::mtk::XCmd;
        const uint32_t cmd = m_curCmd;
        if (payload.size() == 56 && (cmd == static_cast<uint32_t>(X::ReadData)
            || cmd == static_cast<uint32_t>(X::Format)
            || (cmd == static_cast<uint32_t>(X::WriteData) && m_paramIndex == 0))) {
            storageParams.append(payload);
            const uint64_t addr = qFromLittleEndian<uint64_t>(payload.constData() + 8);
            flashTarget.insert(addr, QStringLiteral("%1/%2")
                .arg(rdLe32(payload.constData())).arg(rdLe32(payload.constData() + 4)));
        }

        if (cmd == static_cast<uint32_t>(X::SetupEnvironment)) {
            emitStatus(0);
            m_expect = Pkt::None;
            return;
        }
        if (cmd == static_cast<uint32_t>(X::SetupHwInitParams)) {
            emitStatus(0);
            // 参考实现：setup_hw_init 之后 DA 回 SYNC 数据包（upload_da1 里的 xread）
            emitDataPacket(le32(kc::mtk::kXflashSyncSignal));
            m_expect = Pkt::None;
            return;
        }
        if (cmd == static_cast<uint32_t>(X::InitExtRam)) {
            // send_emi 是两段式：
            //   ① 裸 xsend(pack("<I", len(emi)))  —— 不回 status
            //   ② send_param([emi])               —— 末尾回一次 status
            if (!m_emiLenSeen) {
                m_emiLen = payload.size() >= 4 ? rdLe32(payload.constData()) : 0;
                m_emiLenSeen = true;
                m_emiBuf.clear();
                emiReceived.clear();
                return;
            }
            m_emiBuf += payload;
            emiReceived = m_emiBuf;
            if (m_emiBuf.size() >= static_cast<int>(m_emiLen)) {
                emitStatus(emiOk ? 0 : 0xC0070004u);
                m_expect = Pkt::None;
            }
            return;
        }
        if (cmd == static_cast<uint32_t>(X::WriteData)) {
            if (m_paramIndex == 0) {
                // 头参数：storage(4) parttype(4) addr(8) size(8) + NandExtension(32)
                if (payload.size() >= 24) {
                    m_curDataAddr = qFromLittleEndian<uint64_t>(payload.constData() + 8);
                    m_curDataSize = qFromLittleEndian<quint64>(payload.constData() + 16);
                    m_curData.clear();
                }
                ++m_paramIndex;
                emitStatus(0); // send_param 末尾的 status
                return;
            }
            // 之后每块 3 个 param：<I 0 / <I 块校验和 / data
            // 🔴 send_param 只在**三个都发完**之后读一次 status，不能每个 param 都回。
            const int phase = (m_paramIndex - 1) % 3;
            if (phase == 1) {
                m_curChunkChecksum = static_cast<uint16_t>(rdLe32(payload.constData()));
            } else if (phase == 2) {
                uint16_t sum = 0;
                for (int i = 0; i < payload.size(); ++i) {
                    sum = static_cast<uint16_t>((sum + static_cast<uint8_t>(payload.at(i))) & 0xFFFF);
                }
                if (sum != m_curChunkChecksum) ++m_badChecksums;
                m_curData += payload;
            }
            ++m_paramIndex;
            if (phase == 2) {
                emitStatus(0); // 这一组 param 的 send_param 末尾 status
                if (static_cast<quint64>(m_curData.size()) >= m_curDataSize) {
                    emitStatus(0); // writeflash 循环结束后的收尾 status
                    flash.insert(m_curDataAddr, m_curData);
                    m_expect = Pkt::None;
                }
            }
            return;
        }
        if (cmd == static_cast<uint32_t>(X::ReadData)) {
            // 「存储类型选错」的真机表现：DA 完整地回一个非 0 status（帧边界完好），
            // 不吐任何数据包。readToDevice 把这种失败归类为"干净拒绝"→ 不毒化会话。
            const uint32_t partType = payload.size() >= 8
                                          ? qFromLittleEndian<uint32_t>(payload.constData() + 4)
                                          : 0;
            if (rejectAllReads || rejectedReadPartTypes.contains(partType)) {
                emitStatus(0xC0040005u);   // 非 0 = 拒绝
                m_expect = Pkt::None;
                return;
            }
            emitStatus(0); // send_param 的 status
            emitStatus(0); // 显式再读一次的 status
            const uint64_t addr = payload.size() >= 24
                                      ? qFromLittleEndian<uint64_t>(payload.constData() + 8)
                                      : 0;
            const quint64 size = payload.size() >= 24
                                     ? qFromLittleEndian<quint64>(payload.constData() + 16)
                                     : 0;
            const QByteArray src = flash.value(addr);
            int pos = 0;
            int blocks = 0;
            while (pos < static_cast<int>(size)) {
                const int block = qMin<int>(static_cast<int>(readPacketLen), static_cast<int>(size) - pos);
                QByteArray chunk = src.mid(pos, block);
                if (chunk.size() < block) chunk.append(block - chunk.size(), '\0');
                emitDataPacket(chunk);
                pos += block;
                ++blocks;
            }
            emitDataPacket(le32(0)); // 收尾
            m_expectedAcks = blocks; // 之后会收到 blocks 个 ack
            m_expect = Pkt::None;
            return;
        }
        if (cmd == static_cast<uint32_t>(X::Format)) {
            ++formatCalls;
            if (!formatOk) {
                emitStatus(0xC0040002u);
                m_expect = Pkt::None;
                return;
            }
            emitStatus(0); // send_param 的 status
            emitStatus(kc::mtk::kXflashStatusComplete); // 显式 status
            m_expect = Pkt::None;
            return;
        }
        emitStatus(0);
        m_expect = Pkt::None;
    }
};
// ═════════════════════════════════════════════════════════════════════════════
//  合成一个最小 DA 文件
// ═════════════════════════════════════════════════════════════════════════════
QByteArray buildDaFile(uint16_t hwCode, const QByteArray& da1, const QByteArray& da2)
{
    // 新版条目长度 0xDC：magic/dword 字段按小端 u16/u32
    constexpr int kEntrySize = 0xDC;
    constexpr int kEntryCount = 1;
    // 🔴 布局必须是 0x00–0x67 头 / 0x68 条目数 / 0x6C 起条目表。
    //    曾经先垫到 0x6C 再 append 条目数 → 计数落在 0x6C、条目表落在 0x70，
    //    整体偏 4 字节 → 解析器在 0x68 读到 0 → "条目数异常 0"。
    QByteArray file(0x68, '\0');
    file.replace(0, 18, QByteArray("MTK_DOWNLOAD_AGENT", 18));

    // count_da（0x68，u32 LE）
    QByteArray count(4, '\0');
    qToLittleEndian<uint32_t>(kEntryCount, count.data());
    file.append(count);

    QByteArray entry(kEntrySize, '\0');
    auto putU16 = [&entry](int off, uint16_t v) { qToLittleEndian<uint16_t>(v, entry.data() + off); };
    auto putU32 = [&entry](int off, uint32_t v) { qToLittleEndian<uint32_t>(v, entry.data() + off); };
    putU16(0x00, kc::mtk::kDaEntryMagic); // 0xDADA
    putU16(0x02, hwCode);
    putU16(0x04, 0x8A00);
    putU16(0x06, 0x0001);
    putU16(0x08, 0x0002);  // sw_version
    putU16(0x0C, 0x0200);  // pagesize
    putU16(0x10, 1);       // entry_region_index
    putU16(0x12, 3);       // entry_region_count = 3

    // region 表从 0x14 起，每项 20 字节
    const int da1Offset = 0x6C + kEntryCount * kEntrySize + 0x40;
    const int da2Offset = da1Offset + da1.size();
    auto putRegion = [&](int index, uint32_t buf, uint32_t len, uint32_t addr, uint32_t sig) {
        const int base = 0x14 + index * 20;
        putU32(base + 0x00, buf);
        putU32(base + 0x04, len);
        putU32(base + 0x08, addr);
        putU32(base + 0x0C, 0);
        putU32(base + 0x10, sig);
    };
    putRegion(0, 0x1000, 0x100, 0x00100000, 0);                     // boot/占位区
    putRegion(1, static_cast<uint32_t>(da1Offset), static_cast<uint32_t>(da1.size()),
              0x4FFF0000, 0x100);                                   // DA1
    putRegion(2, static_cast<uint32_t>(da2Offset), static_cast<uint32_t>(da2.size()),
              0x68000000, 0x100);                                   // DA2

    file.append(entry);
    file.append(QByteArray(0x40, '\0'));  // 填充到 da1Offset
    file.append(da1);
    file.append(da2);
    return file;
}

QString writeTempFile(const QString& dir, const QString& name, const QByteArray& data)
{
    const QString path = QDir(dir).absoluteFilePath(name);
    QFile file(path);
    if (!file.open(QIODevice::WriteOnly | QIODevice::Truncate)) return QString();
    file.write(data);
    file.close();
    return path;
}

// ═════════════════════════════════════════════════════════════════════════════
//  用例
// ═════════════════════════════════════════════════════════════════════════════

void testHandshake()
{
    std::printf("[1] BROM 握手（回显取反）\n");
    {
        MockMtkDevice device;
        kc::mtk::BromSession session(&device, kBorrow);
        QString error;
        check(session.handshake(&error), QStringLiteral("正确回显应握手成功（%1）").arg(error));
    }
    {
        MockMtkDevice device;
        device.handshakeEchoBad = true;
        kc::mtk::BromSession session(&device, kBorrow);
        QString error;
        check(!session.handshake(&error), QStringLiteral("错误回显必须握手失败"));
        check(!error.isEmpty(), QStringLiteral("握手失败要有可读原因"));
    }
}

void testHwCode()
{
    std::printf("[2] GET_HW_CODE（0xFD，大端两个 u16）\n");
    MockMtkDevice device;
    device.hwCode = 0x6768;
    kc::mtk::BromSession session(&device, kBorrow);
    QString error;
    // 不握手直接发 GET_HW_CODE 也应被接受（假设备在 Handshake 状态会吃掉命令字节，
    // 所以这里先握手对齐状态机）。
    check(session.handshake(&error), QStringLiteral("预置：握手成功"));
    uint16_t hw = 0;
    check(session.getHwCode(&hw, &error), QStringLiteral("读 HW code 应成功（%1）").arg(error));
    checkEq(hw, 0x6768, QStringLiteral("HW code"));
}

void testReadWrite32()
{
    std::printf("[3] BROM READ32 / WRITE32（0xD1 / 0xD4）\n");
    MockMtkDevice device;
    kc::mtk::BromSession session(&device, kBorrow);
    QString error;
    check(session.handshake(&error), QStringLiteral("预置：握手成功"));

    const QVector<uint32_t> values{ 0xDEADBEEF, 0x12345678, 0xA5A5A5A5 };
    check(session.write32(0x40000000, values, &error), QStringLiteral("WRITE32 应成功（%1）").arg(error));

    QVector<uint32_t> readback;
    check(session.read32(0x40000000, 3, &readback, &error), QStringLiteral("READ32 应成功（%1）").arg(error));
    checkEq(readback.size(), 3, QStringLiteral("读回字数"));
    check(readback == values, QStringLiteral("读写往返一致"));
}

void testSendDa()
{
    std::printf("[4] SEND_DA（长度宣告 / 分块 / 校验和回读 / SLA）\n");
    {
        MockMtkDevice device;
        kc::mtk::BromSession session(&device, kBorrow);
        QString error;
        check(session.handshake(&error), QStringLiteral("预置：握手成功"));

        QByteArray da(200000, 'D');
        for (int i = 0; i < da.size(); ++i) da[i] = static_cast<char>(i * 7 & 0xFF);
        const uint32_t sigLen = 0x100;
        check(session.sendDa(0x4FFF0000, da, sigLen, &error),
              QStringLiteral("SEND_DA 应成功（%1）").arg(error));
        checkEq(device.daReceived.size(), da.size(), QStringLiteral("设备收到的 DA 字节数"));
        check(device.daReceived == da.left(da.size()), QStringLiteral("DA 内容逐字节一致"));
    }
    {
        MockMtkDevice device;
        device.slaRequired = true;
        kc::mtk::BromSession session(&device, kBorrow);
        QString error;
        check(session.handshake(&error), QStringLiteral("预置：握手成功"));
        QByteArray da(1024, 'S');
        check(!session.sendDa(0x4FFF0000, da, 0, &error), QStringLiteral("SLA 场景必须失败"));
        check(error.contains(QStringLiteral("SLA")), QStringLiteral("错误信息要点明 SLA（实得：%1）").arg(error));
    }
}

void testDaFile()
{
    std::printf("[5] DA 文件解析 / 选条目 / 取 region\n");

    const QByteArray da1(0x400, 'A');
    const QByteArray da2(0x600, 'B');
    const QByteArray content = buildDaFile(0x6768, da1, da2);

    // 夹具落在 exe 目录而不是系统 Temp：本机安全软件会按应用拦 Temp 下的写入
    // （表现为 QFile::open 返回「拒绝访问」，与文件 ACL 无关，2026-11-18 复现，
    //   估计与 unsigned 的 freshly-built 二进制命中了启发式规则有关），
    //   与测试逻辑无关 —— 断言内容一字未动。
    const QString dir = QCoreApplication::applicationDirPath() + QStringLiteral("/kc-mtk-test");
    QDir().mkpath(dir);
    const QString path = writeTempFile(dir, QStringLiteral("MTK_AllInOne_DA.bin"), content);
    check(!path.isEmpty(), QStringLiteral("写入合成 DA 文件"));

    check(kc::mtk::DaFile::looksLikeDaFile(path, nullptr), QStringLiteral("头部识别为 DA 文件"));

    QVector<kc::mtk::DaEntry> entries;
    QString error;
    check(kc::mtk::DaFile::parse(path, &entries, &error),
          QStringLiteral("解析 DA 文件（%1）").arg(error));
    checkEq(entries.size(), 1, QStringLiteral("条目数"));
    if (entries.isEmpty()) return;

    checkEq(entries.at(0).hwCode, 0x6768, QStringLiteral("hw_code"));
    checkEq(entries.at(0).entryRegionCount, 3, QStringLiteral("region 数"));
    check(entries.at(0).da1() != nullptr && entries.at(0).da2() != nullptr,
          QStringLiteral("region[1]/region[2] 就位"));

    QString why;
    const kc::mtk::DaEntry* picked = kc::mtk::DaFile::pickForHwCode(entries, 0x6768, &why);
    check(picked != nullptr, QStringLiteral("按 hw code 选中条目（%1）").arg(why));
    check(kc::mtk::DaFile::pickForHwCode(entries, 0x9999, &why) == nullptr,
          QStringLiteral("不存在的 hw code 必须选不中"));
    check(why.contains(QStringLiteral("0x9999")), QStringLiteral("选不中时给出可读原因"));

    QByteArray got;
    check(kc::mtk::DaFile::readRegion(path, *entries.at(0).da1(), &got, &error),
          QStringLiteral("读 DA1 region（%1）").arg(error));
    check(got == da1, QStringLiteral("DA1 内容一致"));
    check(kc::mtk::DaFile::readRegion(path, *entries.at(0).da2(), &got, &error),
          QStringLiteral("读 DA2 region（%1）").arg(error));
    check(got == da2, QStringLiteral("DA2 内容一致"));
}

void testXflash()
{
    std::printf("[6] XFlash（DA2）会话：握手 / 包长 / 写入 / 读回 / 擦除\n");

    MockMtkDevice device;
    device.writePacketLen = 0x1000;  // 4KB 写块
    device.readPacketLen = 0x8000;   // 32KB 读块

    kc::mtk::BromSession brom(&device, kBorrow);
    QString error;
    check(brom.handshake(&error), QStringLiteral("预置：BROM 握手"));
    check(brom.sendDa(0x4FFF0000, QByteArray(4096, 'D'), 0x100, &error),
          QStringLiteral("预置：SEND_DA"));
    check(brom.jumpDa(0x4FFF0000, &error), QStringLiteral("预置：JUMP_DA"));

    kc::mtk::XflashSession xflash(brom.transport());
    checkCall([&] { return xflash.waitDaReady(&error); },
              QStringLiteral("等 DA 就绪 0xC0"), error);
    checkCall([&] { return xflash.handshakeStage2(&error); },
              QStringLiteral("DA2 握手"), error);

    uint32_t w = 0;
    uint32_t r = 0;
    checkCall([&] { return xflash.getPacketLength(&w, &r, &error); },
              QStringLiteral("GET_PACKET_LENGTH"), error);
    checkEq(w, 0x1000, QStringLiteral("写包长"));
    checkEq(r, 0x8000, QStringLiteral("读包长"));

    QString agent;
    checkCall([&] { return xflash.getConnectionAgent(&agent, &error); },
              QStringLiteral("GET_CONNECTION_AGENT"), error);
    checkEq(agent == QStringLiteral("brom") ? 1 : 0, 1, QStringLiteral("agent 内容"));

    checkCall([&] { return xflash.bootTo(0x68000000, QByteArray(2048, 'E'), 0, &error); },
              QStringLiteral("BOOT_TO DA2"), error);
    checkEq(device.da2Received.size(), 2048, QStringLiteral("设备收到的 DA2 字节数"));

    // ── 写入（0x2500 字节 > 一个写包，验证分块 + 逐块校验和） ──
    const QByteArray image(0x2500, 'W');
    checkCall([&] {
        return xflash.writeData(0x1000, kc::mtk::DaStorage::Emmc,
                                static_cast<uint32_t>(kc::mtk::EmmcPartitionType::User), image, &error);
    }, QStringLiteral("WRITE_DATA"), error);
    checkEq(device.m_badChecksums, 0, QStringLiteral("分块校验和错误数"));

    {
        // 长度按 512 扇区对齐（0x2500 = 9472，9472 % 512 = 256 → 补 256 个 0）
        QByteArray expected = image;
        expected.append(512 - (image.size() % 512), '\0');
        const QByteArray got = device.flash.value(0x1000);
        checkEq(got.size(), expected.size(), QStringLiteral("设备侧收到的写入字节数"));
        check(got == expected, QStringLiteral("设备侧写入内容与镜像一致（含扇区补齐）"));
    }

    // ── 读回 ──
    QByteArray readback;
    checkCall([&] {
        return xflash.readData(0x1000, 0x19000, kc::mtk::DaStorage::Emmc,
                               static_cast<uint32_t>(kc::mtk::EmmcPartitionType::User), &readback, &error);
    }, QStringLiteral("READ_DATA"), error);
    checkEq(readback.size(), 0x19000, QStringLiteral("读回字节数"));

    // ── 擦除 ──
    checkCall([&] {
        return xflash.format(0x2000, 0x1000, kc::mtk::DaStorage::Emmc,
                             static_cast<uint32_t>(kc::mtk::EmmcPartitionType::User), &error);
    }, QStringLiteral("FORMAT"), error);
    checkEq(device.formatCalls, 1, QStringLiteral("FORMAT 调用次数"));
}

// 独立应答脚本：测试畸形输入不依赖 Mock 的正常状态机，也不调用被测编码函数。
QByteArray wireHeader(uint32_t length)
{
    return QByteArray::fromHex("efeeeefe01000000") + le32(length);
}

QByteArray wirePacket(const QByteArray& payload)
{
    return wireHeader(static_cast<uint32_t>(payload.size())) + payload;
}

QByteArray readReadyScript()
{
    const QByteArray ok = wirePacket(QByteArray(4, '\0'));
    return ok + ok + ok; // 命令确认、参数确认、读取就绪
}

class ScriptTransport : public kc::mtk::ITransport {
public:
    QByteArray incoming;
    QByteArray written;
    int maxRead = 0;
    int reads = 0;
    std::function<void(int)> onRead;

    bool write(const QByteArray& data) override { written += data; return true; }
    QByteArray readExact(int bytes, int timeoutMs) override
    {
        Q_UNUSED(timeoutMs)
        maxRead = qMax(maxRead, bytes);
        const QByteArray result = incoming.left(bytes);
        incoming.remove(0, result.size());
        ++reads;
        if (onRead) onRead(reads);
        return result;
    }
    bool isOpen() const override { return true; }
    QString lastError() const override { return QString(); }
};

class ShortWriteDevice : public QIODevice {
public:
    explicit ShortWriteDevice(qint64 limit) : m_limit(limit) { open(WriteOnly | Unbuffered); }
    QByteArray accepted;
protected:
    qint64 readData(char*, qint64) override { return -1; }
    qint64 writeData(const char* data, qint64 size) override
    {
        if (m_limit < 0) return -1;
        const qint64 n = qMin(size, m_limit);
        accepted.append(data, static_cast<int>(n));
        return n;
    }
private:
    qint64 m_limit;
};

class FragmentedSource : public QIODevice {
public:
    explicit FragmentedSource(const QByteArray& data) : m_data(data) { open(ReadOnly | Unbuffered); }
    bool isSequential() const override { return true; }
protected:
    qint64 readData(char* data, qint64 size) override
    {
        const int n = static_cast<int>(qMin<qint64>(qMin<qint64>(size, 7), m_data.size() - m_pos));
        for (int i = 0; i < n; ++i) data[i] = m_data.at(m_pos + i);
        m_pos += n;
        return n;
    }
    qint64 writeData(const char*, qint64) override { return -1; }
private:
    QByteArray m_data;
    int m_pos = 0;
};

class GeneratedSource : public QIODevice {
public:
    explicit GeneratedSource(quint64 size) : m_size(size) { open(ReadOnly | Unbuffered); }
    quint64 consumed = 0;
    bool isSequential() const override { return true; }
protected:
    qint64 readData(char* data, qint64 size) override
    {
        const qint64 n = static_cast<qint64>(qMin<quint64>(static_cast<quint64>(size), m_size - consumed));
        for (qint64 i = 0; i < n; ++i) data[i] = 'S';
        consumed += static_cast<quint64>(n);
        return n;
    }
    qint64 writeData(const char*, qint64) override { return -1; }
private:
    quint64 m_size;
};

void testStorage64AndStreaming()
{
    std::printf("[9] 64 位存储线格式 / 流式补齐 / 包长上限\n");
    MockMtkDevice device;
    device.writePacketLen = 0xFFFFFFFFu;
    device.readPacketLen = 0xFFFFFFFFu;
    kc::mtk::BromSession brom(&device, kBorrow);
    kc::mtk::XflashSession xf(&device);
    QString error;
    check(brom.handshake(&error), QStringLiteral("64 位测试预置：BROM 握手"));
    check(brom.jumpDa(0x4FFF0000, &error), QStringLiteral("64 位测试预置：JUMP_DA"));
    check(xf.waitDaReady(&error), QStringLiteral("64 位测试预置：DA 就绪"));
    check(xf.handshakeStage2(&error), QStringLiteral("64 位测试预置：DA 握手"));
    checkEq(xf.writePacketSize(), 67108864, QStringLiteral("异常协商写包长限制在 64MiB"));
    checkEq(xf.readPacketSize(), 67108864, QStringLiteral("异常协商读包长限制在 64MiB"));
    device.readPacketLen = 512; // Mock 只模拟小数据，高地址不需要大内存。

    constexpr quint64 addr = 0x1234567800ull;
    constexpr uint32_t part = 8; // eMMC USER 的线值
    FragmentedSource source(QByteArray(513, 'W'));
    checkCall([&] { return xf.writeFromDevice(addr, 513, kc::mtk::DaStorage::Emmc, part, &source, &error); },
              QStringLiteral("高地址流式写入（源设备每次最多 7 字节）"), error);
    const QByteArray expectedData = QByteArray(513, 'W') + QByteArray(511, '\0');
    check(device.flash.value(addr) == expectedData, QStringLiteral("高地址内容含正确末扇区补零"));
    check(!device.flash.contains(0x34567800u), QStringLiteral("高地址写入未落到截断后的低地址"));
    checkEq(device.m_badChecksums, 0, QStringLiteral("流式分片的设备端校验和"));

    QByteArray readback;
    QBuffer destination(&readback);
    destination.open(QIODevice::WriteOnly);
    checkCall([&] { return xf.readToDevice(addr, 1024, kc::mtk::DaStorage::Emmc, part, &destination, &error); },
              QStringLiteral("高地址流式读回"), error);
    check(readback == expectedData, QStringLiteral("高地址读回为固定预期字节而非低地址内容"));
    checkCall([&] { return xf.format(addr, 1024, kc::mtk::DaStorage::Emmc, part, &error); },
              QStringLiteral("高地址擦除"), error);

    // 来自 IIQQ 规范的固定字节向量：storage=1、part=8、addr=0x1234567800、size=1024。
    const QByteArray expectedParam = QByteArray::fromHex(
        "010000000800000000785634120000000004000000000000"
        "0000000000000000000000000000000000000000000000000000000000000000");
    checkEq(expectedParam.size(), 56, QStringLiteral("固定存储参数向量长度"));
    checkEq(device.storageParams.size(), 3, QStringLiteral("写/读/擦除各发送一个存储参数"));
    for (const QByteArray& param : device.storageParams)
        check(param == expectedParam, QStringLiteral("写/读/擦除线参数保留完整 64 位地址"));
    check(device.packets.contains(QByteArray::fromHex("efeeeefe0100000038000000") + expectedParam),
          QStringLiteral("参数包头声明 56 字节，正文为固定线向量"));
}

void testLargeStorageStreams()
{
    std::printf("[14] 超过 4GiB 的流长度，不分配整分区内存\n");
    constexpr quint64 addr = 0x1234567800ull;
    constexpr quint64 size = 0x100000200ull;
    const QByteArray expectedParam = QByteArray::fromHex(
        "010000000800000000785634120000000002000001000000"
        "0000000000000000000000000000000000000000000000000000000000000000");
    const QByteArray ok = wirePacket(QByteArray(4, '\0'));
    {
        ScriptTransport tp;
        tp.incoming = ok + ok + ok;
        kc::mtk::XflashSession xf(&tp);
        bool cancel = false;
        xf.setCancelFn([&] { return cancel; });
        xf.setProgressFn([&](qint64, qint64 total) {
            checkEq(total, 4294967808ll, QStringLiteral("大镜像进度总长度不截断"));
            cancel = true;
        });
        GeneratedSource source(size);
        QString error;
        check(!xf.writeFromDevice(addr, size, kc::mtk::DaStorage::Emmc, 8, &source, &error),
              QStringLiteral("大镜像流式写首块后按请求取消"));
        checkEq(static_cast<qint64>(source.consumed), 1024, QStringLiteral("取消前只读一个有界源块"));
        check(tp.written.mid(16, 68) == QByteArray::fromHex("efeeeefe0100000038000000") + expectedParam,
              QStringLiteral("WRITE_DATA 参数的地址及长度均保留高 32 位"));
        check(!xf.isUsable(), QStringLiteral("大镜像中断后废弃 RAW 会话"));
    }
    {
        ScriptTransport tp;
        tp.incoming = readReadyScript() + wirePacket(QByteArray(512, 'R'));
        kc::mtk::XflashSession xf(&tp);
        bool cancel = false;
        xf.setCancelFn([&] { return cancel; });
        xf.setProgressFn([&](qint64, qint64) { cancel = true; });
        QByteArray data;
        QBuffer out(&data);
        out.open(QIODevice::WriteOnly);
        QString error;
        check(!xf.readToDevice(addr, size, kc::mtk::DaStorage::Emmc, 8, &out, &error),
              QStringLiteral("大分区流式读首块后按请求取消"));
        check(data == QByteArray(512, 'R'), QStringLiteral("大分区只输出已收到的一个数据块"));
        check(tp.written.mid(16, 68) == QByteArray::fromHex("efeeeefe0100000038000000") + expectedParam,
              QStringLiteral("READ_DATA 长度不截断到 512"));
    }
    {
        ScriptTransport tp;
        tp.incoming = ok + ok + wirePacket(QByteArray::fromHex("05000440"));
        kc::mtk::XflashSession xf(&tp);
        QString error;
        check(xf.format(addr, size, kc::mtk::DaStorage::Emmc, 8, &error),
              QStringLiteral("大分区擦除接受完整的完成状态"));
        check(tp.written.mid(16, 68) == QByteArray::fromHex("efeeeefe0100000038000000") + expectedParam,
              QStringLiteral("FORMAT 长度保留高 32 位"));
    }
}

void testStatusLengths()
{
    std::printf("[10] 状态包长度边界\n");
    for (uint32_t length : {0u, 1u, 3u, 5u, 65540u, 0xFFFFFFFFu}) {
        ScriptTransport tp;
        tp.incoming = wireHeader(length);
        if (length <= 5) tp.incoming += QByteArray(static_cast<int>(length), '\0');
        kc::mtk::XflashSession xf(&tp);
        checkEq(xf.status(), kc::mtk::XflashSession::kFrameError,
                QStringLiteral("坏状态长度 %1 必须返回帧错误").arg(length));
        check(tp.maxRead <= 12, QStringLiteral("坏状态长度不触发正文分配或读取"));
    }
    for (const QByteArray& payload : {QByteArray::fromHex("3412"), QByteArray::fromHex("34120000"),
                                    QByteArray::fromHex("3412000000000000")}) {
        ScriptTransport tp;
        tp.incoming = wirePacket(payload);
        kc::mtk::XflashSession xf(&tp);
        checkEq(xf.status(), 0x1234, QStringLiteral("合法状态字保持小端解析"));
    }
}

void testReadFailures()
{
    std::printf("[11] 读回严格长度 / 畸形帧 / 丢失收尾\n");
    const QByteArray data = wirePacket(QByteArray(512, 'R'));
    const QByteArray tail = wirePacket(QByteArray(4, '\0'));
    struct Case { const char* name; quint64 size; QByteArray response; };
    const Case cases[] = {
        {"空数据包", 512, wirePacket(QByteArray())},
        {"提前零状态", 512, tail + tail},
        {"提前错误状态", 512, wirePacket(QByteArray::fromHex("01000000"))},
        {"短数据后提前零状态", 1024, data + tail + tail},
        {"超量数据", 512, wirePacket(QByteArray(513, 'R')) + tail},
        {"UINT32_MAX 包长", 512, wireHeader(0xFFFFFFFFu)},
        {"超过 64MiB 包长", 512, wireHeader(67108865u)},
        {"正文短读", 512, wireHeader(512) + QByteArray(31, 'R')},
        {"包头短读", 512, wireHeader(512).left(5)},
        {"丢失收尾", 512, data},
        {"收尾包头短读", 512, data + tail.left(7)},
        {"收尾正文短读", 512, data + tail.left(14)},
        {"收尾长度 1", 512, data + wirePacket(QByteArray(1, '\0'))},
        {"收尾长度 3", 512, data + wirePacket(QByteArray(3, '\0'))},
        {"收尾 magic 错误", 512, data + QByteArray(12, '\0')},
        {"收尾非零", 512, data + wirePacket(QByteArray::fromHex("02000000"))},
        {"额外全零数据不能当尾状态", 512, data + wirePacket(QByteArray(512, '\0')) + tail},
    };
    for (const Case& c : cases) {
        ScriptTransport tp;
        tp.incoming = readReadyScript() + c.response;
        kc::mtk::XflashSession xf(&tp);
        QByteArray out("旧数据");
        QString error;
        const bool ok = xf.readData(0, c.size, kc::mtk::DaStorage::Emmc, 8, &out, &error);
        check(!ok, QStringLiteral("%1 必须失败").arg(QString::fromUtf8(c.name)));
        check(out.isEmpty(), QStringLiteral("失败的 QByteArray wrapper 不暴露部分结果"));
        check(!error.isEmpty(), QStringLiteral("读回失败提供原因"));
        const int written = tp.written.size();
        check(!xf.xsend(kc::mtk::XCmd::ReadData), QStringLiteral("读回失败后禁止继续发命令"));
        checkEq(tp.written.size(), written, QStringLiteral("失效会话不再写 transport"));
        check(tp.maxRead <= 67108864, QStringLiteral("所有读取请求均有界"));
    }
    for (int tailSize : {2, 4}) {
        ScriptTransport tp;
        tp.incoming = readReadyScript() + data + wirePacket(QByteArray(tailSize, '\0'));
        kc::mtk::XflashSession xf(&tp);
        QByteArray out;
        QString error;
        check(xf.readData(0, 512, kc::mtk::DaStorage::Emmc, 8, &out, &error),
              QStringLiteral("恰好 512 字节加完整零尾状态应成功"));
        check(out == QByteArray(512, 'R'), QStringLiteral("成功读回精确固定字节内容"));
        check(tp.incoming.isEmpty(), QStringLiteral("成功消费完整收尾且不留下残帧"));
        const QByteArray expectedWire = QByteArray::fromHex(
            "efeeeefe010000000400000005000100"
            "efeeeefe0100000038000000010000000800000000000000000000000002000000000000"
            "0000000000000000000000000000000000000000000000000000000000000000"
            "efeeeefe010000000400000000000000");
        check(tp.written == expectedWire, QStringLiteral("合法读取线时序固定为命令、参数、单次块 ACK"));
    }
}

void testStreamShortWritesAndCancellation()
{
    std::printf("[12] 流式目标短写 / 取消 / 失效会话\n");
    for (qint64 limit : {qint64(-1), qint64(0), qint64(511)}) {
        ScriptTransport tp;
        tp.incoming = readReadyScript() + wirePacket(QByteArray(512, 'R'))
                      + wirePacket(QByteArray(4, '\0'));
        kc::mtk::XflashSession xf(&tp);
        ShortWriteDevice out(limit);
        QString error;
        check(!xf.readToDevice(0, 512, kc::mtk::DaStorage::Emmc, 8, &out, &error),
              QStringLiteral("目标 write 返回 %1 应失败").arg(limit));
        check(!xf.isUsable(), QStringLiteral("短写发生在 RAW 中，必须废弃会话"));
        checkEq(tp.written.size(), 84, QStringLiteral("短写后不能向设备确认数据块"));
    }
    {
        ScriptTransport tp;
        kc::mtk::XflashSession xf(&tp);
        xf.setCancelFn([] { return true; });
        QByteArray out;
        QString error;
        check(!xf.readData(0, 512, kc::mtk::DaStorage::Emmc, 8, &out, &error),
              QStringLiteral("传输前取消应失败"));
        check(tp.written.isEmpty(), QStringLiteral("传输前取消不发送命令"));
    }
    {
        ScriptTransport tp;
        bool cancel = false;
        tp.incoming = readReadyScript() + wirePacket(QByteArray(512, 'R'))
                      + wirePacket(QByteArray(4, '\0'));
        tp.onRead = [&](int count) { if (count == 8) cancel = true; }; // 数据正文返回时取消
        kc::mtk::XflashSession xf(&tp);
        xf.setCancelFn([&] { return cancel; });
        QByteArray bytes;
        QBuffer out(&bytes);
        out.open(QIODevice::WriteOnly);
        QString error;
        check(!xf.readToDevice(0, 512, kc::mtk::DaStorage::Emmc, 8, &out, &error),
              QStringLiteral("RAW 正文读取中取消应失败"));
        check(bytes.isEmpty(), QStringLiteral("取消后不再将正文写入目标"));
        cancel = false;
        check(!xf.xsend(kc::mtk::XCmd::ReadData), QStringLiteral("清取消标志也不能复用中断的会话"));
    }
    {
        ScriptTransport tp;
        bool cancel = false;
        const QByteArray ok = wirePacket(QByteArray(4, '\0'));
        tp.incoming = ok + ok + ok + ok;
        kc::mtk::XflashSession xf(&tp);
        xf.setCancelFn([&] { return cancel; });
        xf.setProgressFn([&](qint64, qint64) { cancel = true; });
        FragmentedSource source(QByteArray(2048, 'W'));
        QString error;
        check(!xf.writeFromDevice(0, 2048, kc::mtk::DaStorage::Emmc, 8, &source, &error),
              QStringLiteral("写入首块后取消应失败"));
        cancel = false;
        check(!xf.isUsable() && !xf.xsend(kc::mtk::XCmd::WriteData),
              QStringLiteral("取消的写入会话不能继续复用"));
    }
    {
        ScriptTransport tp;
        const QByteArray ok = wirePacket(QByteArray(4, '\0'));
        tp.incoming = ok + ok;
        kc::mtk::XflashSession xf(&tp);
        FragmentedSource source(QByteArray(31, 'W'));
        QString error;
        check(!xf.writeFromDevice(0, 512, kc::mtk::DaStorage::Emmc, 8, &source, &error),
              QStringLiteral("源设备未提供声明的字节数应失败"));
        check(!xf.isUsable(), QStringLiteral("源短读中断 RAW 会话"));
    }
    {
        ScriptTransport tp;
        bool cancel = false;
        const QByteArray ok = wirePacket(QByteArray(4, '\0'));
        tp.incoming = ok + ok + wirePacket(QByteArray::fromHex("04000440"));
        tp.onRead = [&](int count) { if (count == 6) cancel = true; };
        kc::mtk::XflashSession xf(&tp);
        xf.setCancelFn([&] { return cancel; });
        QString error;
        check(!xf.format(0, 512, kc::mtk::DaStorage::Emmc, 8, &error),
              QStringLiteral("FORMAT 进度轮询中取消应失败"));
        cancel = false;
        check(!xf.isUsable(), QStringLiteral("取消的 FORMAT 会话不能继续复用"));
    }
    {
        MockMtkDevice device;
        kc::mtk::BromSession brom(&device, kBorrow);
        brom.setCancelFn([] { return true; });
        QString error;
        check(!brom.handshake(&error), QStringLiteral("BROM 握手取消回调生效"));
    }
}

void testWriteWireAndTail()
{
    std::printf("[15] 合法写入线时序 / 写入丢尾\n");
    const QByteArray ok = wirePacket(QByteArray(4, '\0'));
    {
        ScriptTransport tp;
        for (int i = 0; i < 7; ++i) tp.incoming += ok;
        kc::mtk::XflashSession xf(&tp);
        QString error;
        check(xf.writeData(0, kc::mtk::DaStorage::Emmc, 8, QByteArray(512, '\0'), &error),
              QStringLiteral("旧写入 wrapper 仍支持合法扇区镜像"));
        const QByteArray expectedWire = QByteArray::fromHex(
            "efeeeefe010000000400000004000100"
            "efeeeefe0100000038000000010000000800000000000000000000000002000000000000"
            "0000000000000000000000000000000000000000000000000000000000000000"
            "efeeeefe010000000400000000000000"
            "efeeeefe010000000400000000000000"
            "efeeeefe0100000000020000") + QByteArray(512, '\0') + QByteArray::fromHex(
            "efeeeefe010000000400000009000100"
            "efeeeefe010000000400000005000800");
        check(tp.written == expectedWire,
              QStringLiteral("写入仍为命令、存储参数、0/校验和/数据、原有下载动作"));
        check(tp.incoming.isEmpty(), QStringLiteral("合法写入状态消费数量保持不变"));
    }
    for (int replies : {3, 4, 5, 6}) {
        ScriptTransport tp;
        for (int i = 0; i < replies; ++i) tp.incoming += ok;
        kc::mtk::XflashSession xf(&tp);
        QString error;
        check(!xf.writeData(0, kc::mtk::DaStorage::Emmc, 8, QByteArray(512, '\0'), &error),
              QStringLiteral("写入收尾/下载动作应答丢失（仅 %1 包）必须失败").arg(replies));
        check(!xf.isUsable(), QStringLiteral("写入收尾异常后禁止复用会话"));
    }
}

void testStorageValidation()
{
    std::printf("[13] 存储长度 / 对齐 / 64 位溢出预检\n");
    struct Case { quint64 addr; quint64 size; };
    const Case cases[] = {
        {0, 0}, {1, 512}, {0, 513},
        {std::numeric_limits<quint64>::max() - 511, 512},
        {0, quint64(1) << 63}
    };
    for (const Case& c : cases) {
        ScriptTransport tp;
        kc::mtk::XflashSession xf(&tp);
        QString error;
        QByteArray bytes;
        QBuffer out(&bytes);
        out.open(QIODevice::WriteOnly);
        check(!xf.readToDevice(c.addr, c.size, kc::mtk::DaStorage::Emmc, 8, &out, &error),
              QStringLiteral("非法读回范围应在命令前拒绝"));
        check(!xf.format(c.addr, c.size, kc::mtk::DaStorage::Emmc, 8, &error),
              QStringLiteral("非法擦除范围应在命令前拒绝"));
        check(tp.written.isEmpty(), QStringLiteral("范围校验失败不接触设备"));
    }
    for (const Case& c : {Case{0, 0}, Case{1, 512},
                          Case{std::numeric_limits<quint64>::max() - 511, 1},
                          Case{0, std::numeric_limits<quint64>::max()}}) {
        ScriptTransport tp;
        kc::mtk::XflashSession xf(&tp);
        FragmentedSource source(QByteArray(512, 'W'));
        QString error;
        check(!xf.writeFromDevice(c.addr, c.size, kc::mtk::DaStorage::Emmc, 8, &source, &error),
              QStringLiteral("写入含补齐的非法范围应在命令前拒绝"));
        check(tp.written.isEmpty(), QStringLiteral("写入范围失败没有发 WRITE_DATA"));
    }
}

void testRegionMapping()
{
    std::printf("[7] scatter region → (DaStorage, parttype) 映射\n");
    struct Case {
        const char* region;
        kc::mtk::StorageType hint;
        kc::mtk::DaStorage storage;
        uint32_t partType;
    };
    const Case cases[] = {
        { "EMMC_USER", kc::mtk::StorageType::Emmc, kc::mtk::DaStorage::Emmc,
          static_cast<uint32_t>(kc::mtk::EmmcPartitionType::User) },
        { "EMMC_BOOT_1", kc::mtk::StorageType::Emmc, kc::mtk::DaStorage::Emmc,
          static_cast<uint32_t>(kc::mtk::EmmcPartitionType::Boot1) },
        { "EMMC_BOOT_2", kc::mtk::StorageType::Emmc, kc::mtk::DaStorage::Emmc,
          static_cast<uint32_t>(kc::mtk::EmmcPartitionType::Boot2) },
        { "EMMC_RPMB", kc::mtk::StorageType::Emmc, kc::mtk::DaStorage::Emmc,
          static_cast<uint32_t>(kc::mtk::EmmcPartitionType::Rpmb) },
        { "UFS_LU0", kc::mtk::StorageType::Ufs, kc::mtk::DaStorage::Ufs,
          static_cast<uint32_t>(kc::mtk::UfsPartitionType::User) },
        { "UFS_LU1", kc::mtk::StorageType::Ufs, kc::mtk::DaStorage::Ufs,
          static_cast<uint32_t>(kc::mtk::UfsPartitionType::Boot1) },
        { "NAND", kc::mtk::StorageType::Nand, kc::mtk::DaStorage::Nand, 0 },
        { "HW_STORAGE_NOR", kc::mtk::StorageType::Nor, kc::mtk::DaStorage::Nor, 0 },
    };

    for (const Case& c : cases) {
        kc::mtk::DaTarget target;
        const bool ok = kc::mtk::regionToTarget(QString::fromLatin1(c.region), c.hint, &target);
        check(ok, QStringLiteral("%1 应可映射").arg(QLatin1String(c.region)));
        if (!ok) continue;
        check(target.storage == c.storage,
              QStringLiteral("%1 的 DaStorage（实得 0x%2）")
                  .arg(QLatin1String(c.region))
                  .arg(static_cast<uint32_t>(target.storage), 0, 16));
        checkEq(target.partType, c.partType, QStringLiteral("%1 的 parttype").arg(QLatin1String(c.region)));
    }

    // region 认不出来时回退到 scatter 顶层 storage
    kc::mtk::DaTarget target;
    check(kc::mtk::regionToTarget(QStringLiteral("user"), kc::mtk::StorageType::Ufs, &target),
          QStringLiteral("裸 \"user\" + UFS 提示应可映射"));
    check(target.storage == kc::mtk::DaStorage::Ufs, QStringLiteral("回退到 UFS"));

    check(!kc::mtk::regionToTarget(QString(), kc::mtk::StorageType::None, &target),
          QStringLiteral("空 region + 无提示 → 必须映射失败"));
}

void testLunMapping()
{
    std::printf("[16] (StorageType, LUN) → (DaStorage, parttype) 映射\n");

    // eMMC：LUN 序号即物理分区槽位 0..7。标签必须与 regionToTarget 同口径（"EMMC-" 前缀）。
    struct LunCase {
        quint32 lun;
        kc::mtk::DaStorage storage;
        uint32_t partType;
    };
    const LunCase emmcCases[] = {
        { 0, kc::mtk::DaStorage::Emmc, static_cast<uint32_t>(kc::mtk::EmmcPartitionType::User) },
        { 1, kc::mtk::DaStorage::Emmc, static_cast<uint32_t>(kc::mtk::EmmcPartitionType::Boot1) },
        { 2, kc::mtk::DaStorage::Emmc, static_cast<uint32_t>(kc::mtk::EmmcPartitionType::Boot2) },
        { 3, kc::mtk::DaStorage::Emmc, static_cast<uint32_t>(kc::mtk::EmmcPartitionType::Rpmb) },
        { 4, kc::mtk::DaStorage::Emmc, static_cast<uint32_t>(kc::mtk::EmmcPartitionType::Gp1) },
        { 5, kc::mtk::DaStorage::Emmc, static_cast<uint32_t>(kc::mtk::EmmcPartitionType::Gp2) },
        { 6, kc::mtk::DaStorage::Emmc, static_cast<uint32_t>(kc::mtk::EmmcPartitionType::Gp3) },
        { 7, kc::mtk::DaStorage::Emmc, static_cast<uint32_t>(kc::mtk::EmmcPartitionType::Gp4) },
    };
    for (const LunCase& c : emmcCases) {
        kc::mtk::DaTarget target;
        const bool ok = kc::mtk::lunToTarget(kc::mtk::StorageType::Emmc, c.lun, &target);
        check(ok, QStringLiteral("eMMC LUN %1 应可映射").arg(c.lun));
        if (!ok) continue;
        check(target.storage == c.storage,
              QStringLiteral("eMMC LUN %1 的 DaStorage（实得 0x%2）")
                  .arg(c.lun).arg(static_cast<uint32_t>(target.storage), 0, 16));
        checkEq(target.partType, c.partType, QStringLiteral("eMMC LUN %1 的 parttype").arg(c.lun));
        check(target.label.startsWith(QStringLiteral("EMMC-")),
              QStringLiteral("eMMC LUN %1 的标签应以 EMMC- 开头（实得「%2」）").arg(c.lun).arg(target.label));
    }

    // UFS：只认 LU0..LU3，与 regionToTarget 的 UFS 口径逐条对齐。
    const LunCase ufsCases[] = {
        { 0, kc::mtk::DaStorage::Ufs, static_cast<uint32_t>(kc::mtk::UfsPartitionType::User) },
        { 1, kc::mtk::DaStorage::Ufs, static_cast<uint32_t>(kc::mtk::UfsPartitionType::Boot1) },
        { 2, kc::mtk::DaStorage::Ufs, static_cast<uint32_t>(kc::mtk::UfsPartitionType::Boot2) },
        { 3, kc::mtk::DaStorage::Ufs, static_cast<uint32_t>(kc::mtk::UfsPartitionType::Rpmb) },
    };
    for (const LunCase& c : ufsCases) {
        kc::mtk::DaTarget target;
        const bool ok = kc::mtk::lunToTarget(kc::mtk::StorageType::Ufs, c.lun, &target);
        check(ok, QStringLiteral("UFS LUN %1 应可映射").arg(c.lun));
        if (!ok) continue;
        check(target.storage == c.storage,
              QStringLiteral("UFS LUN %1 的 DaStorage（实得 0x%2）")
                  .arg(c.lun).arg(static_cast<uint32_t>(target.storage), 0, 16));
        checkEq(target.partType, c.partType, QStringLiteral("UFS LUN %1 的 parttype").arg(c.lun));
        check(target.label.startsWith(QStringLiteral("UFS-")),
              QStringLiteral("UFS LUN %1 的标签应以 UFS- 开头（实得「%2」）").arg(c.lun).arg(target.label));
    }

    // 两份口径必须一致：同一 LU 经 region 串与经 lun 应映射到同一个 parttype。
    for (quint32 lun = 0; lun < 4; ++lun) {
        kc::mtk::DaTarget viaLun;
        kc::mtk::DaTarget viaRegion;
        const QString region = QStringLiteral("UFS_LU%1").arg(lun);
        const bool okLun = kc::mtk::lunToTarget(kc::mtk::StorageType::Ufs, lun, &viaLun);
        const bool okRegion = kc::mtk::regionToTarget(region, kc::mtk::StorageType::Ufs, &viaRegion);
        check(okLun && okRegion, QStringLiteral("%1 两条路径都应可映射").arg(region));
        if (okLun && okRegion) {
            checkEq(viaLun.partType, static_cast<qint64>(viaRegion.partType),
                    QStringLiteral("%1 两条路径的 parttype 必须一致").arg(region));
        }
    }

    // 越界与不支持的存储类型：必须一律返回 false（猜一个 parttype 只会让 DA 拒命令）。
    kc::mtk::DaTarget target;
    const quint32 emmcOutOfRange[] = { 8, 9, 99, 0xFFFFFFFFu };
    for (quint32 lun : emmcOutOfRange) {
        check(!kc::mtk::lunToTarget(kc::mtk::StorageType::Emmc, lun, &target),
              QStringLiteral("eMMC LUN %1 越界 → 必须失败").arg(lun));
    }
    check(!kc::mtk::lunToTarget(kc::mtk::StorageType::Ufs, 4, &target),
          QStringLiteral("UFS LUN 4 越界 → 必须失败"));
    check(!kc::mtk::lunToTarget(kc::mtk::StorageType::Ufs, 99, &target),
          QStringLiteral("UFS LUN 99 越界 → 必须失败"));
    check(!kc::mtk::lunToTarget(kc::mtk::StorageType::None, 0, &target),
          QStringLiteral("StorageType::None + LUN 0 → 必须失败"));
    check(!kc::mtk::lunToTarget(kc::mtk::StorageType::Nand, 0, &target),
          QStringLiteral("NAND 没有 LUN 语义 → 必须失败"));
    check(!kc::mtk::lunToTarget(kc::mtk::StorageType::Nor, 0, &target),
          QStringLiteral("NOR 没有 LUN 语义 → 必须失败"));
    check(!kc::mtk::lunToTarget(kc::mtk::StorageType::Sdmmc, 0, &target),
          QStringLiteral("SDMMC 不是 MTK 目标存储 → 必须失败"));
    check(!kc::mtk::lunToTarget(kc::mtk::StorageType::Emmc, 0, nullptr),
          QStringLiteral("out 为 null → 必须失败"));

    // 失败时不得把 out 写成半成品（解析失败仍能安全读取上一次的值）。
    kc::mtk::DaTarget preserved;
    preserved.partType = 0xAABBCCDDu;
    preserved.label = QStringLiteral("untouched");
    check(!kc::mtk::lunToTarget(kc::mtk::StorageType::Emmc, 42, &preserved),
          QStringLiteral("越界调用应返回 false"));
    checkEq(preserved.partType, 0xAABBCCDD,
            QStringLiteral("越界失败时不得改写 out->partType"));
    check(preserved.label == QStringLiteral("untouched"),
          QStringLiteral("越界失败时不得改写 out->label"));
}

void testExtractEmi()
{
    std::printf("[8] preloader → EMI（DRAM 参数）抽取\n");

    // A：bldr 串在开头（xflash 体系）→ 整段 data 就是 EMI
    {
        QByteArray pl(0x40, static_cast<char>(0xAB));
        pl.replace(0, 21, QByteArray("MTK_BLOADER_INFO_v10", 21));
        const QByteArray emi = kc::mtk::extractEmiFromPreloader(pl);
        check(emi == pl, QStringLiteral("bldr 串在开头时应原样返回（实得 %1 字节）").arg(emi.size()));
    }

    // B：bldr 串在中间 + 有 MTK_BIN → 取 MTK_BIN + 0xC 之后
    {
        QByteArray pl(0x100, static_cast<char>(0x11));
        pl.replace(0x20, 21, QByteArray("MTK_BLOADER_INFO_v10", 21));
        pl.replace(0x60, 7, QByteArray("MTK_BIN", 7));
        const QByteArray emi = kc::mtk::extractEmiFromPreloader(pl);
        check(emi == pl.mid(0x60 + 0xC), QStringLiteral("老式路径应取 MTK_BIN + 0xC 之后"));
    }

    // C：两样都没有 → 空（调用方只警告，不判死）
    {
        const QByteArray pl(0x100, static_cast<char>(0x22));
        check(kc::mtk::extractEmiFromPreloader(pl).isEmpty(),
              QStringLiteral("无 EMI 特征时应返回空而不是瞎猜"));
    }

    // D：EMI magic 路径（4D 4D 4D 01 38 00 00 00）后的切片不能越界崩
    {
        QByteArray pl(0x200, static_cast<char>(0x33));
        pl.replace(0x10, 8, QByteArray("\x4D\x4D\x4D\x01\x38\x00\x00\x00", 8));
        // mlen @0x20 / siglen @0x2C（相对切片后），故意给个越界的 mlen
        qToLittleEndian<uint32_t>(0xFFFFF, pl.data() + 0x10 + 0x20);
        qToLittleEndian<uint32_t>(0x10, pl.data() + 0x10 + 0x2C);
        const QByteArray emi = kc::mtk::extractEmiFromPreloader(pl);
        check(emi.isEmpty(), QStringLiteral("越界的 mlen 必须被边界检查挡下（不崩、不瞎猜）"));
    }
}

// ═════════════════════════════════════════════════════════════════════════════
//  [17] 读分区表的存储类型判定（绝不猜测）
// ═════════════════════════════════════════════════════════════════════════════

/// 把 MockMtkDevice 走完 BROM → JUMP_DA → DA2 握手，得到一个可用的 XFlash 会话。
/// 复制的是 testXflash() 的既有时序，不新造第二条路径。
struct DaProbeHarness {
    MockMtkDevice device;
    kc::mtk::BromSession brom{ &device, kBorrow };
    kc::mtk::XflashSession xflash{ brom.transport() };

    bool boot(QString* error)
    {
        if (!brom.handshake(error)) return false;
        if (!brom.sendDa(0x4FFF0000, QByteArray(4096, 'D'), 0x100, error)) return false;
        if (!brom.jumpDa(0x4FFF0000, error)) return false;
        if (!xflash.waitDaReady(error)) return false;
        return xflash.handshakeStage2(error);
    }
};

void testReadStorageResolution()
{
    std::printf("[17] 读分区表存储类型：用 UI 值 / 用探测值 / 探测不出不猜\n");

    // ── ① UI 给了明确值：不探测、不改写，直接采用 ──────────────────────
    //    这条是回归护栏：旧实现只在 storageType==0 时才进探测分支，若改成"总是
    //    探测"，用户手选的 eMMC 会被 UFS 机型的探测结果悄悄覆盖。
    for (kc::mtk::StorageType requested : { kc::mtk::StorageType::Ufs,
                                            kc::mtk::StorageType::Emmc }) {
        DaProbeHarness h;
        QString error;
        check(h.boot(&error), QStringLiteral("预置：引导 DA（%1）").arg(error));
        const int packetsBefore = h.device.packets.size();
        kc::mtk::StorageType out = kc::mtk::StorageType::None;
        QString storageError;
        check(kc::mtk::resolveReadStorage(&h.xflash, requested, &out, &storageError),
              QStringLiteral("UI 明确值 %1 应直接采用").arg(kc::mtk::storageTypeName(requested)));
        check(out == requested, QStringLiteral("UI 明确值 %1 不得被改写（实得 %2）")
                                    .arg(kc::mtk::storageTypeName(requested),
                                         kc::mtk::storageTypeName(out)));
        check(storageError.isEmpty(), QStringLiteral("UI 明确值不产生提示文案"));
        checkEq(h.device.packets.size(), packetsBefore,
                QStringLiteral("UI 明确值时不得发送任何探测命令"));
    }

    // ── ② 未知 + DA 能回答 GET_UFS_INFO → 判定 UFS（不是 eMMC！）────────
    //    这正是用户报的根因场景：UFS 机型的 USER parttype=3，猜成 eMMC(8) 必拒。
    {
        DaProbeHarness h;
        QString error;
        check(h.boot(&error), QStringLiteral("预置：引导 DA（%1）").arg(error));
        check(h.device.ufsInfoImplemented && h.device.emmcInfoImplemented,
              QStringLiteral("预置：Mock 两条查询命令都实现"));
        kc::mtk::StorageType out = kc::mtk::StorageType::None;
        QString storageError;
        check(kc::mtk::resolveReadStorage(&h.xflash, kc::mtk::StorageType::None, &out, &storageError),
              QStringLiteral("未知时探测应成功"));
        check(out == kc::mtk::StorageType::Ufs,
              QStringLiteral("探测命中 UFS 时不得判成 eMMC（实得 %1）")
                  .arg(kc::mtk::storageTypeName(out)));
        check(storageError.isEmpty(), QStringLiteral("探测成功不产生错误文案"));
        check(h.xflash.isUsable(), QStringLiteral("探测是只读查询，不得毒化会话"));
    }

    // ── ③ 未知 + GET_UFS_INFO 被裁掉、GET_EMMC_INFO 可用 → 判定 eMMC ───
    {
        DaProbeHarness h;
        h.device.ufsInfoImplemented = false;
        QString error;
        check(h.boot(&error), QStringLiteral("预置：引导 DA（%1）").arg(error));
        kc::mtk::StorageType out = kc::mtk::StorageType::None;
        QString storageError;
        check(kc::mtk::resolveReadStorage(&h.xflash, kc::mtk::StorageType::None, &out, &storageError),
              QStringLiteral("UFS 查询不可用但 eMMC 可用时应探测成功"));
        check(out == kc::mtk::StorageType::Emmc,
              QStringLiteral("应判定为 eMMC（实得 %1）").arg(kc::mtk::storageTypeName(out)));
        check(h.xflash.isUsable(), QStringLiteral("一条查询被拒后会话仍可用"));
    }

    // ── ④ 两条查询都问不出来 → 试读反证：先 UFS 再 eMMC，成功即采用 ─────
    //    这是用户明确要求的行为：DA 不支持类型查询时不要放弃，用 LBA0 试读反证。
    {
        DaProbeHarness h;
        h.device.ufsInfoImplemented = false;
        h.device.emmcInfoImplemented = false;
        QString error;
        check(h.boot(&error), QStringLiteral("预置：引导 DA（%1）").arg(error));
        kc::mtk::StorageType out = kc::mtk::StorageType::None;
        QString storageError;
        check(kc::mtk::resolveReadStorage(&h.xflash, kc::mtk::StorageType::None, &out, &storageError),
              QStringLiteral("查询不可用时应靠试读判定成功，而不是直接放弃（%1）")
                  .arg(storageError));
        check(out != kc::mtk::StorageType::None,
              QStringLiteral("试读成功后必须给出确定的存储类型"));
        check(storageError.isEmpty(), QStringLiteral("试读成功不产生错误文案"));
        check(h.xflash.isUsable(), QStringLiteral("试读成功不得毒化会话"));
    }

    // ── ④b 关键用例：UFS(parttype=3) 被拒、eMMC(8) 可读 → 必须判定 eMMC ──
    //    这条直接验证「先试 UFS 再试 eMMC」走通，且第一次被拒**不毁掉会话**。
    {
        DaProbeHarness h;
        h.device.ufsInfoImplemented = false;
        h.device.emmcInfoImplemented = false;
        // UFS 的 USER parttype = 3；把它拒掉，只放行 eMMC 的 8。
        h.device.rejectedReadPartTypes.insert(3);
        QString error;
        check(h.boot(&error), QStringLiteral("预置：引导 DA（%1）").arg(error));
        kc::mtk::StorageType out = kc::mtk::StorageType::None;
        QString storageError;
        check(kc::mtk::resolveReadStorage(&h.xflash, kc::mtk::StorageType::None, &out, &storageError),
              QStringLiteral("UFS 被拒后应改用 eMMC 试读成功（%1）").arg(storageError));
        check(out == kc::mtk::StorageType::Emmc,
              QStringLiteral("UFS 被拒时必须判定为 eMMC（实得 %1）")
                  .arg(kc::mtk::storageTypeName(out)));
        // 🔴 最重要的一条：第一次 READ_DATA 被"干净拒绝"之后，会话必须还活着，
        //    否则第二次尝试连字节都发不出去 —— 这正是旧实现做不了试错的原因。
        check(h.xflash.isUsable(),
              QStringLiteral("DA 干净拒绝一次 READ_DATA 不得毒化会话（否则试错法不成立）"));
    }

    // ── ④c 两条试读都被拒 → 失败、不猜、且会话仍可用（可直接手动选后重试）──
    {
        DaProbeHarness h;
        h.device.ufsInfoImplemented = false;
        h.device.emmcInfoImplemented = false;
        h.device.rejectAllReads = true;
        QString error;
        check(h.boot(&error), QStringLiteral("预置：引导 DA（%1）").arg(error));
        kc::mtk::StorageType out = kc::mtk::StorageType::Ufs; // 故意预置：失败不得改写
        QString storageError;
        check(!kc::mtk::resolveReadStorage(&h.xflash, kc::mtk::StorageType::None, &out, &storageError),
              QStringLiteral("两条路都试过仍失败时必须返回 false，而不是猜一个"));
        check(out == kc::mtk::StorageType::Ufs,
              QStringLiteral("失败时不得改写 out（实得 %1）")
                  .arg(kc::mtk::storageTypeName(out)));
        check(!storageError.isEmpty(), QStringLiteral("失败必须给出可读原因"));
        check(storageError.contains(QStringLiteral("存储")),
              QStringLiteral("提示要指向「存储」下拉框（实得：%1）").arg(storageError));
        check(storageError.contains(QStringLiteral("重试")),
              QStringLiteral("提示要说清可以直接重试（实得：%1）").arg(storageError));
        // 🔴 关键不变量：试读失败**不毒化**会话 —— 用户手动选了类型就能立刻重试。
        check(h.xflash.isUsable(), QStringLiteral("试读失败不得毒化会话（否则用户必须重连）"));
        check(kc::mtk::resolveReadStorage(&h.xflash, kc::mtk::StorageType::Ufs, &out, &storageError),
              QStringLiteral("试读失败后，UI 给出明确值应立即成功（无需重连）"));
        check(out == kc::mtk::StorageType::Ufs, QStringLiteral("第二次直接采用 UI 值"));
    }

    // ── ⑤ 会话为空 → 失败且不崩（ensureReady 之后仍可能发生）────────────
    {
        kc::mtk::StorageType out = kc::mtk::StorageType::None;
        QString storageError;
        check(!kc::mtk::resolveReadStorage(nullptr, kc::mtk::StorageType::None, &out, &storageError),
              QStringLiteral("空会话 + 未知类型必须失败"));
        check(!storageError.isEmpty(), QStringLiteral("空会话也要给出可读原因"));
        check(kc::mtk::resolveReadStorage(nullptr, kc::mtk::StorageType::Emmc, &out, &storageError),
              QStringLiteral("空会话 + UI 明确值时不必探测，应直接采用"));
        check(out == kc::mtk::StorageType::Emmc, QStringLiteral("空会话仍采用 UI 值"));
    }

    // ── ⑥ 失效会话（StorageTransfer 已毒化）→ 失败，不假装能探 ─────────
    //    模拟"上一次读已把会话弄坏"：probeStorageType 自身会拒绝，这里验证失败口径。
    {
        ScriptTransport tp; // 无应答脚本：探测必然失败
        kc::mtk::XflashSession xf(&tp);
        kc::mtk::StorageType out = kc::mtk::StorageType::None;
        QString storageError;
        check(!kc::mtk::resolveReadStorage(&xf, kc::mtk::StorageType::None, &out, &storageError),
              QStringLiteral("DA 无应答时判定必须失败"));
        check(storageError.contains(QStringLiteral("存储")),
              QStringLiteral("无应答的失败提示同样要指向「存储」下拉框（实得：%1）").arg(storageError));
    }
}

// ═════════════════════════════════════════════════════════════════════════════
//  XML（文本）DA 假设备
//
//  与 MockMtkDevice 的区别：那个按**二进制**包头逐字节应答；文本 DA 没有包头，
//  帧边界只有一个 NUL。所以这里的假设备按「收到 NUL 就处理一整条命令」工作，
//  并按**脚本表**回一条文本应答 —— 这样测的是链路上的帧语义，而不是我自己
//  再实现一遍解析（用被测代码校验被测代码 = 什么都测不出来）。
// ═════════════════════════════════════════════════════════════════════════════
class MockXmlDa : public kc::mtk::ITransport {
public:
    // ── 观测 ────────────────────────────────────────────────────────────
    QByteArray received;      // 主机写来的原始字节（含 NUL）
    QStringList commands;     // 解析出的每条命令体（不含 NUL）
    int clears = 0;

    // ── 可配置行为 ──────────────────────────────────────────────────────
    /// 命令体 → 应答体（**不含**结尾 NUL，假设备自己补）。
    /// 表里没有的命令回 ERR!UNKNOWN-COMMAND，便于"命令拼错了"立刻暴露。
    QHash<QString, QByteArray> replies;
    /// 这些命令只回 NUL（空帧）—— 用来测"收到一帧但内容为空"。
    QSet<QString> emptyReplies;
    /// 这些命令**完全沉默**（一个字节都不回）—— 测超时路径。
    QSet<QString> silent;
    /// 应答的结尾字节。默认 NUL；改成别的可以验证"终止符不对 → 超时失败"。
    QByteArray terminator = QByteArray(1, '\0');

    // ── ITransport ──────────────────────────────────────────────────────
    bool write(const QByteArray& data) override
    {
        received += data;
        m_in += data;
        pump();
        return true;
    }

    QByteArray readExact(int bytes, int timeoutMs) override
    {
        Q_UNUSED(timeoutMs)
        if (bytes <= 0) return QByteArray();
        if (m_out.size() < bytes) {
            // 和 MockMtkDevice 同口径：交还已有的部分，让协议层按长度判失败
            // （"设备没准备好"必须暴露成失败，而不是悄悄挂住）。
            const QByteArray partial = m_out;
            m_out.clear();
            return partial;
        }
        const QByteArray out = m_out.left(bytes);
        m_out.remove(0, bytes);
        return out;
    }

    bool isOpen() const override { return true; }
    QString lastError() const override { return QString(); }
    int maxWritePacket() const override { return 0x400; }
    void clear() override
    {
        ++clears;
        // 🔴 真机的 clear() 只丢缓冲里的残留；这里连同"还没发出来的应答"一起丢，
        //    正是为了验证"上一次超时的半帧不会被当成本帧应答"这条不变量。
        m_out.clear();
    }

    /// 追加一个 Message 包（DA 日志）：payload = u32 优先级 + 正文。
    /// 公开：测试要能"在真应答之前先塞一个日志包"来验证跳过逻辑。
    void appendMessage(const QByteArray& text)
    {
        QByteArray payload;
        payload.append(QByteArray(4, '\0'));   // 优先级 = 0
        payload += text;
        QByteArray header(kc::mtk::kXmlPacketHeaderLen, '\0');
        qToLittleEndian<quint32>(kc::mtk::kXmlPacketMagic, header.data());
        qToLittleEndian<quint32>(kc::mtk::kXmlDataTypeMessage, header.data() + 4);
        qToLittleEndian<quint32>(static_cast<quint32>(payload.size()), header.data() + 8);
        m_out += header;
        m_out += payload;
    }

private:
    QByteArray m_in;
    QByteArray m_out;

    /// 按 12 字节包头切帧：`<III` magic/datatype/length + payload。
    /// 🔴 这是 2026-11-05 修正后的真实线格式。旧的「纯文本 + NUL 流式」假设是错的 ——
    ///    XML DA 与 XFlash 共用同一个包头，差别只在 payload 内容。
    void pump()
    {
        while (true) {
            if (m_in.size() < kc::mtk::kXmlPacketHeaderLen) return;
            const quint32 magic = qFromLittleEndian<quint32>(m_in.constData());
            const quint32 datatype = qFromLittleEndian<quint32>(m_in.constData() + 4);
            const quint32 length = qFromLittleEndian<quint32>(m_in.constData() + 8);
            if (magic != kc::mtk::kXmlPacketMagic) { m_in.clear(); return; }
            if (length > static_cast<quint32>(kc::mtk::kXmlMaxFrameBytes)) { m_in.clear(); return; }
            const int total = kc::mtk::kXmlPacketHeaderLen + static_cast<int>(length);
            if (m_in.size() < total) return;

            QByteArray payload = m_in.mid(kc::mtk::kXmlPacketHeaderLen, static_cast<int>(length));
            m_in.remove(0, total);
            Q_UNUSED(datatype)

            // payload 是 XML 文本 + 结尾 NUL，削掉 NUL 得到命令体。
            while (payload.endsWith('\0')) payload.chop(1);
            const QString cmd = QString::fromUtf8(payload);
            commands.append(cmd);
            if (silent.contains(cmd)) continue;

            QByteArray body;
            if (emptyReplies.contains(cmd)) {
                body = QByteArray();
            } else if (replies.contains(cmd)) {
                body = replies.value(cmd);
            } else {
                body = QByteArray("ERR!UNKNOWN-COMMAND");
            }
            appendFlow(body);
        }
    }

    /// 追加一个 ProtocolFlow 应答包：12 字节包头 + (正文 + 结尾 NUL)。
    void appendFlow(const QByteArray& text)
    {
        QByteArray payload = text;
        if (!payload.endsWith('\0')) payload.append('\0');
        QByteArray header(kc::mtk::kXmlPacketHeaderLen, '\0');
        qToLittleEndian<quint32>(kc::mtk::kXmlPacketMagic, header.data());
        qToLittleEndian<quint32>(kc::mtk::kXmlDataTypeFlow, header.data() + 4);
        qToLittleEndian<quint32>(static_cast<quint32>(payload.size()), header.data() + 8);
        m_out += header;
        m_out += payload;
    }
};

void testXmlSession()
{
    std::printf("[19] XML（文本）DA 会话：命令帧 / 应答帧 / 字段 / 结果\n");



    // ── ① sendCommand 能收发一条完整命令，且线上是「12 字节包头 + 体 + NUL」──
    {
        MockXmlDa device;
        device.replies.insert(QStringLiteral("CMD:START"), QByteArray("ACK"));
        kc::mtk::XmlSession session(&device);
        QString response;
        QString error;
        check(session.sendCommand(QStringLiteral("CMD:START"), &response, &error),
              QStringLiteral("CMD:START 应收到应答（%1）").arg(error));
        checkEq(device.commands.size(), 1, QStringLiteral("假设备收到的命令条数"));
        check(device.commands.value(0) == QStringLiteral("CMD:START"),
              QStringLiteral("假设备解析出的命令体"));

        // 🔴 线格式（2026-11-05 修正后）：12 字节包头 + XML 文本 + 结尾 NUL。
        //    早期版本按「纯文本 + NUL」直发是错的 —— XML DA 与 XFlash 共用包头。
        //    ⚠️ 注意 `QByteArray("CMD:START\0")` 的长度是 **9**（const char* 在第一个
        //       NUL 处截断），必须显式给长度才是含 NUL 的 10 字节。
        const QByteArray expectedPayload = QByteArray("CMD:START\0", 10);
        const int expectedLen =
            kc::mtk::kXmlPacketHeaderLen + static_cast<int>(expectedPayload.size());
        checkEq(device.received.size(), expectedLen,
                QStringLiteral("线上长度 = 12 字节包头 + 命令体 + NUL"));
        checkEq(qFromLittleEndian<quint32>(device.received.constData()),
                kc::mtk::kXmlPacketMagic, QStringLiteral("包头 magic 必须是 0xFEEEEEEF"));
        checkEq(qFromLittleEndian<quint32>(device.received.constData() + 4),
                kc::mtk::kXmlDataTypeFlow, QStringLiteral("命令包的 datatype 必须是 ProtocolFlow(1)"));
        checkEq(qFromLittleEndian<quint32>(device.received.constData() + 8),
                static_cast<quint32>(expectedPayload.size()),
                QStringLiteral("包头 length 必须等于 payload 长度（含 NUL）"));
        check(device.received.mid(kc::mtk::kXmlPacketHeaderLen) == expectedPayload,
              QStringLiteral("payload 必须是「命令体 + 单个 NUL」"));
        check(response == QStringLiteral("ACK"),
              QStringLiteral("应答文本原样带回（实得「%1」）").arg(response));
    }

    // ── ② 应答帧的边界：只吃一帧，后续帧不受影响 ─────────────────────────
    {
        MockXmlDa device;
        device.replies.insert(QStringLiteral("CMD:END"), QByteArray("result=OK"));
        kc::mtk::XmlSession session(&device);
        QString response;
        QString error;
        check(session.sendCommand(QStringLiteral("CMD:END"), &response, &error),
              QStringLiteral("CMD:END 应收到应答"));
        check(response == QStringLiteral("result=OK"), QStringLiteral("应答不含终止符本身"));
        check(session.isUsable(), QStringLiteral("正常往返后会话仍可用"));
    }

    // ── ③ fieldValue：整词匹配 / 属性 / 大小写 / 自闭合 / 缺失 ──────────
    {
        const QString r = QStringLiteral(
            "<response><result>OK</result><size>1024</size>"
            "<size_x>999</size_x><name unit=\"KB\">boot</name><empty/></response>");
        using kc::mtk::XmlSession;
        check(XmlSession::fieldValue(r, QStringLiteral("result")) == QStringLiteral("OK"),
              QStringLiteral("取 result 字段"));
        check(XmlSession::fieldValue(r, QStringLiteral("size")) == QStringLiteral("1024"),
              QStringLiteral("取 size 不能命中 size_x（实得「%1」）")
                  .arg(XmlSession::fieldValue(r, QStringLiteral("size"))));
        check(XmlSession::fieldValue(r, QStringLiteral("size_x")) == QStringLiteral("999"),
              QStringLiteral("取 size_x 字段"));
        check(XmlSession::fieldValue(r, QStringLiteral("name")) == QStringLiteral("boot"),
              QStringLiteral("带属性的元素也能取值"));
        check(XmlSession::fieldValue(r, QStringLiteral("empty")).isEmpty(),
              QStringLiteral("自闭合元素没有值"));
        check(XmlSession::fieldValue(r, QStringLiteral("missing")).isEmpty(),
              QStringLiteral("不存在的字段返回空串"));
        check(XmlSession::fieldValue(QStringLiteral("<response><size>1"), QStringLiteral("size")).isEmpty(),
              QStringLiteral("元素未闭合时不瞎猜内容"));
        check(XmlSession::fieldValue(r, QStringLiteral("RESULT")) == QStringLiteral("OK"),
              QStringLiteral("字段名大小写不敏感"));
        check(XmlSession::fieldValue(QString(), QStringLiteral("result")).isEmpty(),
              QStringLiteral("空应答返回空串"));
        check(XmlSession::fieldValue(r, QString()).isEmpty(),
              QStringLiteral("空字段名返回空串"));
        // 近似闭合标签不能当成闭合：</result_extra> 不是 </result>。
        check(XmlSession::fieldValue(QStringLiteral("<result>OK</result_extra>"),
                                     QStringLiteral("result")).isEmpty(),
              QStringLiteral("闭合标签也必须整词匹配"));
    }

    // ── ④ resultOk：ACK / result=OK / ERR! 各分支 ───────────────────────
    {
        using kc::mtk::XmlSession;
        QString detail;
        check(XmlSession::resultOk(QStringLiteral("ACK"), &detail),
              QStringLiteral("裸 ACK 判成功（%1）").arg(detail));
        check(XmlSession::resultOk(QStringLiteral("result=OK"), &detail),
              QStringLiteral("result=OK 判成功（%1）").arg(detail));
        check(XmlSession::resultOk(QStringLiteral("<response><result>OK</result></response>"), &detail),
              QStringLiteral("<result>OK</result> 判成功（%1）").arg(detail));

        check(!XmlSession::resultOk(QStringLiteral("ERR!UNSUPPORTED"), &detail),
              QStringLiteral("ERR!UNSUPPORTED 必须判失败"));
        check(detail.contains(QStringLiteral("UNSUPPORTED")),
              QStringLiteral("失败原因要带出 DA 的原话（实得：%1）").arg(detail));
        check(!XmlSession::resultOk(QStringLiteral("result=ERR!FLASH-BUSY"), &detail),
              QStringLiteral("result=ERR!xxx 必须判失败"));
        check(detail.contains(QStringLiteral("FLASH-BUSY")),
              QStringLiteral("result=ERR! 的原因要被带出来（实得：%1）").arg(detail));

        // 🔴 最重要的两条：读不懂的应答**绝不能**判成功。
        check(!XmlSession::resultOk(QStringLiteral("WHATEVER"), &detail),
              QStringLiteral("认不出的应答必须判失败"));
        check(!detail.isEmpty(), QStringLiteral("认不出的应答要给出原因"));
        check(!XmlSession::resultOk(QString(), &detail), QStringLiteral("空应答必须判失败"));
        check(!XmlSession::resultOk(QStringLiteral("result=MAYBE"), &detail),
              QStringLiteral("result 值不是 OK 时必须判失败"));
        check(!XmlSession::resultOk(QStringLiteral("ACK:done"), &detail),
              QStringLiteral("带尾巴的 ACK 未获确认，不得当成功"));
    }

    // ── ⑤ 超时：设备沉默 → sendCommand 失败，且不留残帧、帧边界仍可信 ───
    {
        MockXmlDa device;
        device.silent.insert(QStringLiteral("CMD:CLEAR"));
        kc::mtk::XmlSession session(&device);
        session.setTimeoutMs(20); // 把"设备沉默"压到毫秒级
        QString response;
        QString error;
        check(!session.sendCommand(QStringLiteral("CMD:CLEAR"), &response, &error),
              QStringLiteral("设备沉默时必须失败"));
        check(!error.isEmpty(), QStringLiteral("超时要给出原因"));
        // 🔴 一个字节都没收到 → 流是干净的 → 不该要求用户重新插拔设备。
        check(session.isUsable(),
              QStringLiteral("纯超时（未收到任何字节）不得毒化会话"));
    }

    // ── ⑥ 包头说长度 N、实际只给了一半 → 会话必须失效 ──────────────────
    {
        class HalfFrameDevice : public kc::mtk::ITransport {
        public:
            QByteArray pending;
            bool write(const QByteArray&) override { return true; }
            QByteArray readExact(int bytes, int) override
            {
                QByteArray out = pending.left(bytes);
                pending.remove(0, out.size());
                return out;
            }
            bool isOpen() const override { return true; }
            QString lastError() const override { return QString(); }
        };
        HalfFrameDevice device;
        // 一个**合法**包头（length=32），但正文只给 4 字节就没下文了。
        // 这是真正会导致"帧边界失步"的场景 —— 包头对了、按 length 读不满。
        QByteArray header(kc::mtk::kXmlPacketHeaderLen, '\0');
        qToLittleEndian<quint32>(kc::mtk::kXmlPacketMagic, header.data());
        qToLittleEndian<quint32>(kc::mtk::kXmlDataTypeFlow, header.data() + 4);
        qToLittleEndian<quint32>(32u, header.data() + 8);
        device.pending = header + QByteArray("resu");
        kc::mtk::XmlSession session(&device);
        session.setTimeoutMs(20);
        QString response;
        QString error;
        check(!session.sendCommand(QStringLiteral("CMD:START"), &response, &error),
              QStringLiteral("包头长度读不满必须失败"));
        check(!session.isUsable(),
              QStringLiteral("吃进半帧后会话必须失效（残帧还在流里）"));
        // 失效后不许再往设备写任何东西 —— 否则错误会叠加成"设备不说话"。
        QString secondError;
        check(!session.sendCommand(QStringLiteral("CMD:END"), &response, &secondError),
              QStringLiteral("失效会话不得继续发命令"));
        check(secondError.contains(QStringLiteral("重新连接")),
              QStringLiteral("失效后的报错要给出下一步（实得：%1）").arg(secondError));
    }

    // ── ⑦ 包头 magic 不对 → 立即失败并把会话置为失效 ────────────────────
    {
        class BadMagicDevice : public kc::mtk::ITransport {
        public:
            QByteArray pending;
            bool write(const QByteArray&) override { return true; }
            QByteArray readExact(int bytes, int) override
            {
                QByteArray out = pending.left(bytes);
                pending.remove(0, out.size());
                return out;
            }
            bool isOpen() const override { return true; }
            QString lastError() const override { return QString(); }
        };
        BadMagicDevice device;
        QByteArray bogus(kc::mtk::kXmlPacketHeaderLen, '\xAA');
        device.pending = bogus;
        kc::mtk::XmlSession session(&device);
        session.setTimeoutMs(20);
        QString response;
        QString error;
        check(!session.sendCommand(QStringLiteral("CMD:START"), &response, &error),
              QStringLiteral("magic 不对时必须失败（不许当成功）"));
        check(error.contains(QStringLiteral("magic")),
              QStringLiteral("报错要点明是包头 magic 不对（实得：%1）").arg(error));
        check(!session.isUsable(),
              QStringLiteral("magic 不对 = 帧边界已失步，会话必须失效"));
        check(response.isEmpty(), QStringLiteral("失败的调用不暴露半截应答"));
    }

    // ── ⑦b DA 日志包（Message）必须被整段消费后跳过，不能当应答 ──────────
    {
        MockXmlDa device;
        device.replies.insert(QStringLiteral("CMD:START"), QByteArray("ACK"));
        // 在真应答之前先塞一个 Message 包。
        device.appendMessage(QByteArray("booting DA..."));
        kc::mtk::XmlSession session(&device);
        QString response;
        QString error;
        check(session.sendCommand(QStringLiteral("CMD:START"), &response, &error),
              QStringLiteral("跳过 Message 包后应能拿到真应答（%1）").arg(error));
        check(response == QStringLiteral("ACK"),
              QStringLiteral("拿到的必须是 ProtocolFlow 应答，不是日志（实得「%1」）").arg(response));
        check(session.isUsable(), QStringLiteral("跳过日志包不算失步"));
    }

    // ── ⑧ 空应答帧：传输层算收到，语义层判失败 ─────────────────────────
    {
        MockXmlDa device;
        device.emptyReplies.insert(QStringLiteral("CMD:CLEAR"));
        kc::mtk::XmlSession session(&device);
        QString response;
        QString error;
        check(session.sendCommand(QStringLiteral("CMD:CLEAR"), &response, &error),
              QStringLiteral("空帧（只有 NUL）在传输层算收到一帧"));
        check(response.isEmpty(), QStringLiteral("空帧的应答文本为空"));
        QString detail;
        check(!kc::mtk::XmlSession::resultOk(response, &detail),
              QStringLiteral("空帧在语义层必须判失败"));
    }

    // ── ⑨ 命令体校验：空命令 / 含 NUL / 带多余终止符 ────────────────────
    {
        MockXmlDa device;
        device.replies.insert(QStringLiteral("CMD:START"), QByteArray("ACK"));
        kc::mtk::XmlSession session(&device);
        QString response;
        QString error;

        check(!session.sendCommand(QString(), &response, &error),
              QStringLiteral("空命令必须被拒绝"));
        check(!session.sendCommand(QStringLiteral("   "), &response, &error),
              QStringLiteral("全空白命令必须被拒绝"));
        check(!session.sendCommand(QStringLiteral("CMD:\0START"), &response, &error),
              QStringLiteral("含 NUL 的命令必须被拒绝（会把帧截断）"));
        check(device.commands.isEmpty(), QStringLiteral("被拒绝的命令一个字节都没发出去"));

        // 调用方多给一个结尾 NUL → 容忍，削掉后正常发送（payload 里只留一个 NUL）。
        check(session.sendCommand(QStringLiteral("CMD:START\0"), &response, &error),
              QStringLiteral("多余结尾 NUL 应被容忍"));
        const QByteArray lastPayload =
            device.received.mid(device.received.size() - 10);   // 最后一条命令的尾部
        check(lastPayload == QByteArray("CMD:START\0", 10),
              QStringLiteral("削掉多余 NUL 后 payload 里仍只有一个终止符"));
    }

    // ── ⑩ 未连接 / transport 为空 → 明确失败 ───────────────────────────
    {
        kc::mtk::XmlSession session(nullptr);
        QString response;
        QString error;
        check(!session.sendCommand(QStringLiteral("CMD:START"), &response, &error),
              QStringLiteral("transport 为空必须失败"));
        check(!error.isEmpty(), QStringLiteral("transport 为空要给出原因"));
    }

    // ── ⑪ 取消：发命令前取消 → 不写 transport ──────────────────────────
    {
        MockXmlDa device;
        device.replies.insert(QStringLiteral("CMD:START"), QByteArray("ACK"));
        kc::mtk::XmlSession session(&device);
        session.setCancelFn([] { return true; });
        QString response;
        QString error;
        check(!session.sendCommand(QStringLiteral("CMD:START"), &response, &error),
              QStringLiteral("发命令前取消必须失败"));
        check(device.received.isEmpty(), QStringLiteral("取消后一个字节都不发"));
    }
}

// 脚本化 XML DA 假设备：按预设顺序吐出完整帧（含 12 字节包头），
// 并记录主机写来的所有字节。
// 🔴 为什么不用 MockXmlDa 的表驱动：数据帧流程是**多帧一问一答**的状态机
//    （OK → UPLOAD-FILE → OK@len → OK → 数据块 → OK …），表驱动表达不了
//    "第几次读该给什么"，用脚本队列才能把主机侧状态机测穿。
class ScriptedDaDevice : public kc::mtk::ITransport {
public:
    QList<QByteArray> script;   // 依次会被主机读到的完整帧
    int pos = 0;
    QByteArray pending;         // 已取出但还没被读走的部分
    QByteArray written;         // 主机写入的全部字节

    static QByteArray textFrame(const QByteArray& text)
    {
        QByteArray payload = text;
        payload.append('\0');
        return frame(kc::mtk::kXmlDataTypeFlow, payload);
    }
    static QByteArray dataFrame(const QByteArray& data)
    {
        return frame(kc::mtk::kXmlDataTypeFlow, data);
    }
    static QByteArray frame(quint32 datatype, const QByteArray& payload)
    {
        QByteArray header(kc::mtk::kXmlPacketHeaderLen, '\0');
        qToLittleEndian<quint32>(kc::mtk::kXmlPacketMagic, header.data());
        qToLittleEndian<quint32>(datatype, header.data() + 4);
        qToLittleEndian<quint32>(static_cast<quint32>(payload.size()), header.data() + 8);
        return header + payload;
    }

    bool write(const QByteArray& data) override
    {
        written += data;
        return true;
    }

    QByteArray readExact(int bytes, int) override
    {
        while (pending.size() < bytes && pos < script.size()) pending += script.at(pos++);
        if (pending.size() < bytes) {
            const QByteArray partial = pending;
            pending.clear();
            return partial;   // 与 ITransport 契约一致：交还已读到的部分
        }
        const QByteArray out = pending.left(bytes);
        pending.remove(0, bytes);
        return out;
    }

    bool isOpen() const override { return true; }
    QString lastError() const override { return QString(); }
    int maxWritePacket() const override { return 0x10000; }
    void clear() override {}
};

void testXmlDa()
{
    std::printf("[20] XML DA 高层封装：命令拼装 / 存储名 / 读写数据帧流程\n");

    // ── ① start / end / clear：命令体正确、三条都成功 ───────────────────
    {
        MockXmlDa device;
        // 应答按**完整 XML** 建表 —— XmlDa 发出去的就是整条 XML。
        const QString startXml = kc::mtk::XmlDa::buildCommand(QStringLiteral("START"));
        const QString endXml = kc::mtk::XmlDa::buildCommand(QStringLiteral("END"));
        const QString clearXml = kc::mtk::XmlDa::buildCommand(QStringLiteral("CLEAR"));
        device.replies.insert(startXml, QByteArray("ACK"));
        device.replies.insert(endXml, QByteArray("result=OK"));
        device.replies.insert(clearXml,
                              QByteArray("<response><result>OK</result></response>"));
        kc::mtk::XmlSession session(&device);
        kc::mtk::XmlDa da(&session);
        QString error;
        check(da.start(&error), QStringLiteral("start()（%1）").arg(error));
        check(da.end(&error), QStringLiteral("end()（%1）").arg(error));
        check(da.clear(&error), QStringLiteral("clear()（%1）").arg(error));
        checkEq(device.commands.size(), 3, QStringLiteral("发出三条命令"));
        check(device.commands.value(0) == startXml,
              QStringLiteral("首条命令是 CMD:START 的完整 XML"));
        check(device.commands.value(1) == endXml,
              QStringLiteral("第二条命令是 CMD:END 的完整 XML"));
        check(device.commands.value(2) == clearXml,
              QStringLiteral("第三条命令是 CMD:CLEAR 的完整 XML"));
        check(da.session() == &session, QStringLiteral("XmlDa 只借用会话，不复制"));
    }

    // ── ② DA 明确拒绝（ERR!）→ 如实失败，并把原话带出来 ─────────────────
    {
        MockXmlDa device;
        const QString clearXml = kc::mtk::XmlDa::buildCommand(QStringLiteral("CLEAR"));
        device.replies.insert(clearXml, QByteArray("ERR!UNSUPPORTED"));
        kc::mtk::XmlSession session(&device);
        kc::mtk::XmlDa da(&session);
        QString error;
        check(!da.clear(&error), QStringLiteral("DA 回 ERR! 时 clear() 必须失败"));
        check(error.contains(QStringLiteral("UNSUPPORTED")),
              QStringLiteral("失败原因要带出 DA 原话（实得：%1）").arg(error));
        check(session.isUsable(),
              QStringLiteral("DA 拒绝一条命令不等于链路坏了，会话应保留"));
    }

    // ── ③ 命令层：拼装正确 + 存储名映射 ─────────────────────────────────
    {
        MockXmlDa device;
        kc::mtk::XmlSession session(&device);
        kc::mtk::XmlDa da(&session);

        // 命令拼装是纯函数，先把模板钉住：这是最容易悄悄改坏的一层。
        const QString startXml = kc::mtk::XmlDa::buildCommand(QStringLiteral("START"));
        check(startXml.contains(QStringLiteral("<command>CMD:START</command>")),
              QStringLiteral("命令模板必须产出 <command>CMD:XXX</command>"));
        check(startXml.contains(QStringLiteral("<da>")) &&
              startXml.contains(QStringLiteral("</da>")) &&
              startXml.contains(QStringLiteral("<version>1.0</version>")),
              QStringLiteral("命令模板必须包在 <da><version>1.0</version>…</da> 里"));
        check(startXml.contains(QStringLiteral("<?xml version=")),
              QStringLiteral("命令模板必须带 XML 声明头"));

        const QStringList fields{ QStringLiteral("<partition>boot</partition>"),
                                  QStringLiteral("<offset>0x0</offset>") };
        const QString withArgs =
            kc::mtk::XmlDa::buildCommand(QStringLiteral("READ-FLASH"), fields);
        check(withArgs.contains(QStringLiteral(
                  "<arg><partition>boot</partition><offset>0x0</offset></arg>")),
              QStringLiteral("参数字段必须按顺序拼进 <arg>…</arg>"));

        check(kc::mtk::XmlDa::memTarget(0x8000, 0x1000) == QStringLiteral("MEM://0x8000:0x1000"),
              QStringLiteral("memTarget 必须产出 MEM://<addr>:<len>"));

        const QString escapedField =
            kc::mtk::XmlDa::field(QStringLiteral("n"), QStringLiteral("a&b<c"));
        check(escapedField == QStringLiteral("<n>a&amp;b&lt;c</n>"),
              QStringLiteral("field() 必须转义 XML 特殊字符（实得：%1）").arg(escapedField));

        // 存储名映射：(类型, LUN) → DA 认的字符串。
        check(kc::mtk::XmlDa::storageNameForLun(kc::mtk::StorageType::Emmc, 0)
                  == QStringLiteral("EMMC-USER"),
              QStringLiteral("eMMC LUN0 → EMMC-USER"));
        check(kc::mtk::XmlDa::storageNameForLun(kc::mtk::StorageType::Emmc, 1)
                  == QStringLiteral("EMMC-BOOT1"),
              QStringLiteral("eMMC LUN1 → EMMC-BOOT1"));
        check(kc::mtk::XmlDa::storageNameForLun(kc::mtk::StorageType::Ufs, 2)
                  == QStringLiteral("UFS-LU2"),
              QStringLiteral("UFS LUN2 → UFS-LU2"));
        check(kc::mtk::XmlDa::storageNameForLun(kc::mtk::StorageType::Emmc, 9).isEmpty(),
              QStringLiteral("越界 LUN 必须返回空串（不能瞎映射）"));
    }

    // ── ④ 读存储：完整数据帧流程（逐块收 + 逐块 ACK）─────────────────────
    {
        ScriptedDaDevice device;
        // 🔴 故意让数据块**结尾是 0x00**、中间也有 0x00：文本帧会削掉结尾 NUL，
        //    数据帧绝不能 —— 否则二进制镜像会被静默改坏，而且长度对不上时
        //    症状会表现为"校验失败"而不是"读取出错"，极难排查。
        const QByteArray part0("\x11\x00\x22\x00", 4);
        const QByteArray part1("\x33\x44\x00\x00", 4);
        device.script = {
            ScriptedDaDevice::textFrame("OK"),
            ScriptedDaDevice::textFrame(
                "<host><version>1.0</version><command>CMD:UPLOAD-FILE</command>"
                "<arg><packet_length>0x1000</packet_length></arg></host>"),
            ScriptedDaDevice::textFrame("OK@0x8"),   // 宣告总共 8 字节
            ScriptedDaDevice::textFrame("OK"),       // 就绪
            ScriptedDaDevice::dataFrame(part0),      // 第 1 块
            ScriptedDaDevice::textFrame("OK"),       // 块确认
            ScriptedDaDevice::dataFrame(part1),      // 第 2 块
            ScriptedDaDevice::textFrame("CMD:END"),  // 收尾
        };
        kc::mtk::XmlSession session(&device);
        kc::mtk::XmlDa da(&session);
        QBuffer out;
        out.open(QIODevice::WriteOnly);
        QString error;
        check(da.readFlash(QStringLiteral("EMMC-USER"), 0, 8, &out, &error),
              QStringLiteral("读存储应成功（%1）").arg(error));
        check(out.data() == part0 + part1,
              QStringLiteral("数据帧里的 0x00 必须原样保留（实得 %1 字节，期望 8）")
                  .arg(out.data().size()));
        check(device.written.contains("OK"),
              QStringLiteral("读流程必须回 ACK（实得写入 %1 字节）").arg(device.written.size()));
    }

    // ── ⑤ 写存储：完整数据帧流程（先 OK@0x0 再发数据块）─────────────────
    {
        ScriptedDaDevice device;
        device.script = {
            ScriptedDaDevice::textFrame("OK"),
            ScriptedDaDevice::textFrame(
                "<host><version>1.0</version><command>CMD:DOWNLOAD-FILE</command>"
                "<arg><packet_length>0x1000</packet_length></arg></host>"),
            ScriptedDaDevice::textFrame("OK"),   // 长度宣告被接受
            ScriptedDaDevice::textFrame("OK"),   // 允许发块
            ScriptedDaDevice::textFrame("OK"),   // 块确认
            ScriptedDaDevice::textFrame("CMD:END"),
            ScriptedDaDevice::textFrame("CMD:START"),
        };
        kc::mtk::XmlSession session(&device);
        kc::mtk::XmlDa da(&session);
        const QByteArray payload("HELLO!", 6);
        QBuffer in;
        in.setData(payload);
        in.open(QIODevice::ReadOnly);
        QString error;
        check(da.writeFlash(QStringLiteral("EMMC-USER"), 0, payload.size(), &in, &error),
              QStringLiteral("写存储应成功（%1）").arg(error));
        // 关键：数据块必须以「12 字节包头 + 原始 payload」出现在线上，
        // 且 payload 原样不动（二进制里的 0x00 不能被削掉）。
        check(device.written.contains(payload),
              QStringLiteral("写流程必须把数据块原样发出去（实得 %1 字节）")
                  .arg(device.written.size()));
    }

    // ── ⑥ 会话为空 → 失败且不崩 ────────────────────────────────────────
    {
        kc::mtk::XmlDa da(nullptr);
        QString error;
        check(!da.start(&error), QStringLiteral("会话为空时 start() 必须失败"));
        check(!error.isEmpty(), QStringLiteral("会话为空要给出原因"));
    }
}

// ── XML DA 启动链路：stage-1 会话初始化 + stage-2（BOOT-TO）──────────────────
//
//  与 testXmlDa 的区别：这里验证**帧序列**——每条会话命令必须按
//  "OK → CMD:END → ACK → CMD:START → ACK" 完整消费，DA 起来后先推的是
//  上线宣告帧。任何一步少发/错发 ACK，DA 的命令上下文就会错位，
//  后面所有命令全线倒挂 —— 所以这组用例全部按帧编号检查顺序。
void testXmlDaBootSequence()
{
    std::printf("[21] XML DA 启动链路：上线宣告 / 会话初始化 / BOOT-TO stage-2\n");

    // 场景 A：完整 stage-1 会话初始化 —— 设备先推 CMD:START 上线宣告，
    // 每条命令都按三帧（OK → CMD:END → CMD:START）交换应答。
    {
        ScriptedDaDevice device;
        device.script = {
            ScriptedDaDevice::textFrame(
                "<host><version>1.0</version><command>CMD:START</command></host>"),
            ScriptedDaDevice::textFrame("OK"),          // CMD:SET-RUNTIME-PARAMETER
            ScriptedDaDevice::textFrame(
                "<host><version>1.0</version><command>CMD:END</command>"
                "<arg><result>OK</result></arg></host>"),
            ScriptedDaDevice::textFrame("CMD:START"),
            ScriptedDaDevice::textFrame("OK"),          // CMD:HOST-SUPPORTED-COMMANDS
            ScriptedDaDevice::textFrame(
                "<host><version>1.0</version><command>CMD:END</command>"
                "<arg><result>OK</result></arg></host>"),
            ScriptedDaDevice::textFrame("CMD:START"),
            ScriptedDaDevice::textFrame("OK"),          // CMD:NOTIFY-INIT-HW
            ScriptedDaDevice::textFrame(
                "<host><version>1.0</version><command>CMD:END</command>"
                "<arg><result>OK</result></arg></host>"),
            ScriptedDaDevice::textFrame("CMD:START"),
            ScriptedDaDevice::textFrame("OK"),          // CMD:SET-HOST-INFO
            ScriptedDaDevice::textFrame(
                "<host><version>1.0</version><command>CMD:END</command>"
                "<arg><result>OK</result></arg></host>"),
            ScriptedDaDevice::textFrame("CMD:START"),
        };
        kc::mtk::XmlSession session(&device);
        session.setTimeoutMs(50);   // 假设备即时应答；超时只用于快速报错
        kc::mtk::XmlDa da(&session);
        QString error;
        QString frame;
        check(da.waitForStartAnnouncement(&frame, &error),
              QStringLiteral("上线宣告应被识别：%1").arg(error));
        check(da.setRuntimeParameter(true, &error),
              QStringLiteral("SET-RUNTIME-PARAMETER：%1").arg(error));
        check(da.announceHostCapabilities(kc::mtk::XmlDa::xmlHostCapability(), &error),
              QStringLiteral("HOST-SUPPORTED-COMMANDS：%1").arg(error));
        check(da.notifyInitHw(&error),
              QStringLiteral("NOTIFY-INIT-HW：%1").arg(error));
        check(da.setHostInfo(QStringLiteral("20261118T101010"), &error),
              QStringLiteral("SET-HOST-INFO：%1").arg(error));
        check(session.isUsable(), QStringLiteral("整套会话完成后帧边界仍可信"));
        const QByteArray w = device.written;
        check(w.contains("CMD:SET-RUNTIME-PARAMETER"),
              QStringLiteral("上线后第一条命令必须是 SET-RUNTIME-PARAMETER"));
        check(w.contains("<version>1.1</version>"),
              QStringLiteral("SET-RUNTIME-PARAMETER 的版本是 1.1"));
        check(w.contains("<initialize_dram>YES</initialize_dram>"),
              QStringLiteral("DRAM 初始化交给 DA 自己（initialize_dram=YES）"));
        check(w.contains("CMD:HOST-SUPPORTED-COMMANDS"),
              QStringLiteral("能力位宣告命令已发出"));
        check(w.contains(kc::mtk::XmlDa::xmlHostCapability().toUtf8()),
              QStringLiteral("host_capability 串必须原样送达"));
        check(w.contains("CMD:NOTIFY-INIT-HW"),
              QStringLiteral("NOTIFY-INIT-HW 已发出"));
        check(w.contains("CMD:SET-HOST-INFO"),
              QStringLiteral("SET-HOST-INFO 已发出"));
        check(w.contains("<info>20261118T101010</info>"),
              QStringLiteral("host info 时间戳已带出"));
        const int idxParam = w.indexOf(QByteArrayLiteral("CMD:SET-RUNTIME-PARAMETER"));
        const int idxCaps = w.indexOf(QByteArrayLiteral("CMD:HOST-SUPPORTED-COMMANDS"));
        const int idxInit = w.indexOf(QByteArrayLiteral("CMD:NOTIFY-INIT-HW"));
        const int idxInfo = w.indexOf(QByteArrayLiteral("CMD:SET-HOST-INFO"));
        check(idxParam >= 0 && idxParam < idxCaps && idxCaps < idxInit && idxInit < idxInfo,
              QStringLiteral("stage-1 会话初始化必须按 SET-RUNTIME-PARAMETER → "
                             "SUPPORTED-COMMANDS → NOTIFY-INIT-HW → SET-HOST-INFO 顺序"));
    }

    // 场景 B：上线帧不是 CMD:START（协议不符）——中止，错误带原文，绝不瞎猜下一步
    {
        ScriptedDaDevice device;
        device.script = {
            ScriptedDaDevice::textFrame(
                "<host><version>1.0</version><command>CMD:SURPRISE</command></host>"),
        };
        kc::mtk::XmlSession session(&device);
        session.setTimeoutMs(50);
        kc::mtk::XmlDa da(&session);
        QString error;
        check(!da.waitForStartAnnouncement(nullptr, &error),
              QStringLiteral("上线帧不是 CMD:START 时必须失败"));
        check(error.contains(QStringLiteral("CMD:START")),
              QStringLiteral("错误原因要写明期望收到 CMD:START"));
    }

    // 场景 C：BOOT-TO stage-2 完整数据帧流程（10 字节 DA2，单包即达）
    {
        ScriptedDaDevice device;
        const QByteArray da2("DA2-IMAGE!", 10);
        device.script = {
            ScriptedDaDevice::textFrame("OK"),          // BOOT-TO
            ScriptedDaDevice::textFrame(
                "<host><version>1.0</version><command>CMD:DOWNLOAD-FILE</command>"
                "<arg><checksum>CHK_NO</checksum><info>stage2</info>"
                "<source_file>MEM://0x7fe83c09a04c:0xa</source_file>"
                "<packet_length>0x1000</packet_length></arg></host>"),
            ScriptedDaDevice::textFrame("OK"),          // OK@0x0a 长度确认
            ScriptedDaDevice::textFrame("OK"),          // OK@0x0 发块许可
            ScriptedDaDevice::textFrame("OK"),          // 数据块确认
            ScriptedDaDevice::textFrame("CMD:END"),     // stage-2 结束帧
            ScriptedDaDevice::textFrame("CMD:START"),   // DA2 复位宣告
        };
        kc::mtk::XmlSession session(&device);
        session.setTimeoutMs(50);
        kc::mtk::XmlDa da(&session);
        QString error;
        check(da.bootToXml(0x40000000, da2, &error),
              QStringLiteral("BOOT-TO：%1").arg(error));
        const QByteArray w = device.written;
        check(w.contains("CMD:BOOT-TO"), QStringLiteral("BOOT-TO 命令已发出"));
        check(w.contains("<at_address>0x40000000</at_address>"),
              QStringLiteral("at_address 已原样送达"));
        check(w.contains("<jmp_address>0x40000000</jmp_address>"),
              QStringLiteral("jmp_address 已原样送达"));
        check(w.contains("MEM://0x7fe83c09a04c:0xa"),
              QStringLiteral("source_file 用固定 MEM:// 窗口 + 长度（协议事实）"));
        check(w.contains(da2), QStringLiteral("DA2 原始字节必须原样送达"));
    }

    // 场景 D：stage-2 被 DA 拒绝（ERR! 出现在 DOWNLOAD-FILE 帧里）——报错且带 DA 原文
    {
        ScriptedDaDevice device;
        device.script = {
            ScriptedDaDevice::textFrame("OK"),
            ScriptedDaDevice::textFrame("ERR!SECURITY"),
        };
        kc::mtk::XmlSession session(&device);
        session.setTimeoutMs(50);
        kc::mtk::XmlDa da(&session);
        QString error;
        check(!da.bootToXml(0x40000000, QByteArray(16, 'Z'), &error),
              QStringLiteral("DA 拒绝 stage-2 时必须失败"));
        check(error.contains(QStringLiteral("SECURITY")),
              QStringLiteral("错误原因要带出 DA 给的 ERR! 原文"));
    }

    // 场景 E：单帧应答的旧 DA / 假设备（没有 CMD:END / CMD:START 两帧）——
    // 会话命令必须容忍，不硬失败（run() 的刻意口径）。
    {
        MockXmlDa device;
        const QString cap = kc::mtk::XmlDa::xmlHostCapability();
        const QString xml = kc::mtk::XmlDa::buildCommand(
            QStringLiteral("HOST-SUPPORTED-COMMANDS"),
            { kc::mtk::XmlDa::field(QStringLiteral("host_capability"), cap) });
        device.replies.insert(xml, QByteArray("ACK"));
        kc::mtk::XmlSession session(&device);
        session.setTimeoutMs(10);   // 假设备没有后续帧，10ms 把容忍等待压没
        kc::mtk::XmlDa da(&session);
        QString error;
        check(da.announceHostCapabilities(cap, &error),
              QStringLiteral("单帧应答必须被容忍：%1").arg(error));
    }

    // 场景 F：用户自带 SLA 签名上传（SECURITY-SET-FLASH-POLICY）——成功路径。
    // 本实现不包含任何私钥；签名字节原样送达即算数。
    {
        ScriptedDaDevice device;
        const QByteArray signature(256, 'S');
        device.script = {
            ScriptedDaDevice::textFrame("OK"),          // SECURITY-SET-FLASH-POLICY
            ScriptedDaDevice::textFrame(
                "<host><version>1.0</version><command>CMD:DOWNLOAD-FILE</command>"
                "<arg><checksum>CHK_NO</checksum><info>sla-auth</info>"
                "<source_file>MEM://0x8000000:0x100</source_file>"
                "<packet_length>0x1000</packet_length></arg></host>"),
            ScriptedDaDevice::textFrame("OK"),          // OK@0x100 长度确认
            ScriptedDaDevice::textFrame("OK"),          // OK@0x0 发块许可
            ScriptedDaDevice::textFrame("OK"),          // 数据块确认
            ScriptedDaDevice::textFrame("CMD:END"),     // 结束帧
            ScriptedDaDevice::textFrame("CMD:START"),   // 复位帧
        };
        kc::mtk::XmlSession session(&device);
        session.setTimeoutMs(50);
        kc::mtk::XmlDa da(&session);
        QString error;
        check(da.uploadSecurityFlashPolicy(signature, &error),
              QStringLiteral("SLA 签名上传：%1").arg(error));
        const QByteArray w = device.written;
        check(w.contains("CMD:SECURITY-SET-FLASH-POLICY"),
              QStringLiteral("SECURITY-SET-FLASH-POLICY 命令已发出"));
        check(w.contains("MEM://0x8000000:0x100"),
              QStringLiteral("签名窗口用参考口径的 MEM://0x8000000"));
        check(w.contains(signature),
              QStringLiteral("签名字节必须原样送达"));
    }

    // 场景 G：空签名 —— 不发任何字节，直接报错
    {
        ScriptedDaDevice device;
        kc::mtk::XmlSession session(&device);
        session.setTimeoutMs(50);
        kc::mtk::XmlDa da(&session);
        QString error;
        check(!da.uploadSecurityFlashPolicy(QByteArray(), &error),
              QStringLiteral("空签名必须失败"));
        check(!error.isEmpty(), QStringLiteral("空签名失败要写明原因"));
        check(device.written.isEmpty(),
              QStringLiteral("空签名不得向设备发任何字节"));
    }

    // 场景 H：DA 拒绝签名（ERR!）——报错且带原文
    {
        ScriptedDaDevice device;
        device.script = {
            ScriptedDaDevice::textFrame("OK"),
            ScriptedDaDevice::textFrame("ERR!SLA-SIGNATURE-INVALID"),
        };
        kc::mtk::XmlSession session(&device);
        session.setTimeoutMs(50);
        kc::mtk::XmlDa da(&session);
        QString error;
        check(!da.uploadSecurityFlashPolicy(QByteArray(256, 'X'), &error),
              QStringLiteral("DA 拒绝签名时必须失败"));
        check(error.contains(QStringLiteral("SLA-SIGNATURE-INVALID")),
              QStringLiteral("错误原因要带出 DA 给的 ERR! 原文"));
    }
}

// GET_TARGET_CONFIG（0xD8）只读诊断：4 字节配置位 + 2 字节状态。
// 只验证三件事：能读回来、位按协议解析、失败/沉默时不拖垮会话。
void testTargetConfig()
{
    std::printf("[22] GET_TARGET_CONFIG（0xD8）只读安全位诊断\n");

    // 场景 A：无安全限制（默认假设备）
    {
        MockMtkDevice device;
        kc::mtk::BromSession session(&device, kBorrow);
        QString error;
        check(session.handshake(&error), QStringLiteral("A: 握手成功"));
        uint32_t tc = 0xFFFFFFFF;
        uint16_t st = 0xFFFF;
        check(session.getTargetConfig(&tc, &st, &error),
              QStringLiteral("A: 目标配置读取成功：%1").arg(error));
        check(tc == 0, QStringLiteral("A: 无安全限制时配置位应为 0x0，实得 0x%1").arg(tc, 8, 16, QLatin1Char('0')));
        check(st == 0, QStringLiteral("A: 状态应为 0x0"));
    }
    // 场景 B：SBC+SLA 置位（0x3）——锁机设备的典型值
    {
        MockMtkDevice device;
        device.targetConfig = 0x00000003;
        kc::mtk::BromSession session(&device, kBorrow);
        QString error;
        check(session.handshake(&error), QStringLiteral("B: 握手成功"));
        uint32_t tc = 0;
        uint16_t st = 0xFFFF;
        check(session.getTargetConfig(&tc, &st, &error),
              QStringLiteral("B: 目标配置读取成功：%1").arg(error));
        check(tc == 0x00000003, QStringLiteral("B: SBC|SLA 位应原样读回（0x3）"));
        check((tc & 0x02) != 0, QStringLiteral("B: SLA 位应置位"));
        check((tc & 0x01) != 0, QStringLiteral("B: SBC 位应置位"));
        check(st == 0, QStringLiteral("B: 状态应为 0x0"));
    }
    // 场景 C：status 非零 —— 必须报错，且错误带状态值
    {
        MockMtkDevice device;
        device.targetConfig = 0x00000002;
        device.targetConfigStatus = 0x0001;
        kc::mtk::BromSession session(&device, kBorrow);
        QString error;
        check(session.handshake(&error), QStringLiteral("C: 握手成功"));
        uint32_t tc = 0xFFFFFFFF;
        uint16_t st = 0xFFFF;
        check(!session.getTargetConfig(&tc, &st, &error),
              QStringLiteral("C: 非零 status 必须判失败"));
        check(!error.isEmpty(), QStringLiteral("C: 失败必须带原因"));
        check(error.contains(QLatin1Char('1')),
              QStringLiteral("C: 错误原因要带出 DA 给的状态值（0x1），实得：%1").arg(error));
    }
    // 场景 D：设备对 0xD8 沉默（老 BROM 不支持）——本次诊断失败，
    // 但不得影响会话后续命令（刷机继续）
    {
        MockMtkDevice device;
        device.targetConfigEnabled = false;
        kc::mtk::BromSession session(&device, kBorrow);
        QString error;
        check(session.handshake(&error), QStringLiteral("D: 握手成功"));
        uint32_t tc = 0xAAAAAAAA;
        check(!session.getTargetConfig(&tc, nullptr, &error),
              QStringLiteral("D: 设备沉默时目标配置读取必须失败"));
        uint16_t code = 0;
        check(session.getHwCode(&code, &error),
              QStringLiteral("D: 目标配置失败不得影响会话：GET_HW_CODE 仍可用（%1）").arg(error));
        check(code == 0x6768, QStringLiteral("D: hw code 仍正确（0x6768）"));
    }
}

} // namespace

/// 一次性吐出预置应答字节流的传输层：设备通常在主机写一次命令后连续回多个字段，
/// 所以这里把整段 script 在首次 write 时送出，后续 readExact 按协议字段消费。
class ScriptedTransport : public kc::mtk::ITransport {
public:
    QByteArray script;
    QByteArray written;

    bool write(const QByteArray& data) override
    {
        written += data;
        if (!m_started && !script.isEmpty()) {
            m_out += script;
            m_started = true;
        }
        return true;
    }
    QByteArray readExact(int bytes, int) override
    {
        const QByteArray out = m_out.left(bytes);
        m_out.remove(0, qMin<qsizetype>(bytes, m_out.size()));
        return out;
    }
    bool isOpen() const override { return true; }
    QString lastError() const override { return {}; }
    int maxWritePacket() const override { return 0x400; }

private:
    QByteArray m_out;
    bool m_started = false;
};

/// BROM 扩展查询：GET_BL_VER / GET_PL_CAP / GET_ME_ID / 0xDA 寄存器 / READ16_A2。
void testBromExtended()
{
    std::printf("\n[BROM extended] 扩展查询 / 寄存器访问\n");
    {
        ScriptedTransport tp;
        tp.script = QByteArray(1, char(kc::mtk::kCmdGetBlVer));
        kc::mtk::BromSession brom(&tp, kc::mtk::BromSession::Ownership::Borrow);
        uint8_t version = 0;
        bool isBrom = false;
        QString error;
        check(brom.getBlVer(&version, &isBrom, &error), "GET_BL_VER 成功");
        check(version == kc::mtk::kCmdGetBlVer && isBrom, "回显 0xFE 判定 BROM 模式");
    }
    {
        ScriptedTransport tp;
        QByteArray caps(8, '\0');
        qToBigEndian<uint32_t>(0x12345678U, caps.data());
        qToBigEndian<uint32_t>(0xABCDEF00U, caps.data() + 4);
        tp.script = QByteArray(1, char(kc::mtk::kCmdGetPlCap)) + caps;
        kc::mtk::BromSession brom(&tp, kc::mtk::BromSession::Ownership::Borrow);
        uint32_t got[2] = {0, 0};
        QString error;
        check(brom.getPlCap(got, &error), "GET_PL_CAP 成功");
        check(got[0] == 0x12345678U && got[1] == 0xABCDEF00U, "PL_CAP 双大端 u32 解析");
    }
    {
        ScriptedTransport tp;
        QByteArray length(4, '\0');
        qToBigEndian<uint32_t>(4U, length.data());
        tp.script = QByteArray(1, char(kc::mtk::kCmdGetMeId)) + length
                  + QByteArrayLiteral("MEID") + QByteArray(2, '\0');
        kc::mtk::BromSession brom(&tp, kc::mtk::BromSession::Ownership::Borrow);
        QByteArray id;
        QString error;
        check(brom.getVariableId(kc::mtk::kCmdGetMeId, &id, &error), "GET_ME_ID 成功");
        check(id == QByteArrayLiteral("MEID"), "ME_ID 长度前缀 + 数据解析");
    }
    {
        ScriptedTransport tp;
        QByteArray zeroStatus(2, '\0');
        QByteArray data(4, '\0');
        qToBigEndian<uint32_t>(0xDEADBEEFU, data.data());
        tp.script = QByteArray(1, char(kc::mtk::kCmdBromRegisterAccess)) + be32(0)
                  + be32(0x10007000) + be32(4) + zeroStatus + data + zeroStatus;
        kc::mtk::BromSession brom(&tp, kc::mtk::BromSession::Ownership::Borrow);
        QByteArray read;
        QString error;
        check(brom.bromRegisterAccess(0x10007000, 4, nullptr, &read, &error),
              "BROM 寄存器读（0xDA）成功");
        check(read == data, "0xDA 读回数据正确");
    }
    {
        ScriptedTransport tp;
        tp.script = QByteArray(1, char(kc::mtk::kCmdRead16A2)) + be32(0x80000000)
                  + be32(2) + QByteArray::fromHex("12345678");
        kc::mtk::BromSession brom(&tp, kc::mtk::BromSession::Ownership::Borrow);
        QVector<uint16_t> words;
        QString error;
        check(brom.read16A2(0x80000000, 2, &words, &error), "READ16_A2 成功");
        check(words.size() == 2 && words.at(0) == 0x1234 && words.at(1) == 0x5678,
              "READ16_A2 大端 16 位解析");
    }
}

/// BROM SLA：密钥由调用方注入，协议与 RSA 算法走一遍假设备。
void testBromSla()
{
    std::printf("\n[BROM SLA] challenge/response（无内置密钥）\n");
    QByteArray modulus(128, char(0));
    modulus[0] = char(0xC1); // 1024-bit，k=128
    modulus[127] = char(0x2D);
    const QByteArray exponent = QByteArray::fromHex("010001");
    const auto key = kc::mtk::MtkSla::keyFromHex(
        QStringLiteral("test"), QStringLiteral("vendor"),
        QString::fromLatin1(modulus.toHex()), QString::fromLatin1(exponent.toHex()));
    check(key.valid() && key.modulus == modulus, "SLA 密钥 hex 解析");

    QByteArray script(1, char(kc::mtk::kCmdSla));
    script += QByteArray(2, '\0');
    QByteArray challengeLength(4, '\0');
    qToBigEndian<uint32_t>(16U, challengeLength.data());
    script += challengeLength + QByteArrayLiteral("0123456789ABCDEF");
    QByteArray responseLength(4, '\0');
    qToBigEndian<uint32_t>(128U, responseLength.data());
    script += responseLength + QByteArray(2, '\0') + QByteArray(4, '\0');

    ScriptedTransport tp;
    tp.script = script;
    kc::mtk::BromSession brom(&tp, kc::mtk::BromSession::Ownership::Borrow);
    QString error;
    QStringList log;
    check(kc::mtk::MtkSla::authenticate(brom, {key}, &log, &error),
          "SLA 认证流程成功（假设备接受任意签名）");
    check(log.join(QStringLiteral("|")).contains(QStringLiteral("认证成功")),
          "SLA 成功日志");

    ScriptedTransport emptyTp;
    emptyTp.script = script;
    kc::mtk::BromSession emptyBrom(&emptyTp, kc::mtk::BromSession::Ownership::Borrow);
    check(!kc::mtk::MtkSla::authenticate(emptyBrom, {}, nullptr, &error),
          "无密钥时 SLA 认证明确失败");
}

/// DA1/DA2 哈希定位与 DA2 安全补丁 —— 已按合规整改（2027-01-01）改为占位空壳：
/// 原实现（短路 sgpt / SLA 校验、禁用 DA.SLA 等）已整体移除，这里只验证占位语义。
void testDaPatch()
{
    std::printf("\n[DA patch] 合规占位：DA 补丁功能已移除\n");
    QByteArray da2(600, char(0));
    da2[8] = char(0x12);
    const QByteArray marker = QByteArrayLiteral("DA.SLA\0ENABLED");
    std::memcpy(da2.data() + 32, marker.constData(), marker.size());

    QByteArray da1(512, char(0));
    da1[16] = char(0xA5);
    check(!kc::mtk::MtkDaPatch::findHash(da1, da2, 0, 0, false).valid(),
          "DA 哈希定位已禁用（返回无效）");

    const auto patched = kc::mtk::MtkDaPatch::patchAndFixHash(da1, da2, 0, 0, false, true, nullptr);
    check(!patched.ok, "DA 补丁入口返回未执行（占位）");
    check(patched.da2 == da2, "占位实现不修改 DA2 字节");
    check(patched.da1 == da1, "占位实现不修改 DA1 字节");
    check(!kc::mtk::MtkDaPatch::isCarbonaraPatched(da1), "Carbonara 识别已禁用");
}

int main(int argc, char** argv)
{
    // 关掉 stdout 缓冲：一旦中途崩了，至少能看到"崩在哪一条用例"。
    std::setvbuf(stdout, nullptr, _IONBF, 0);

    QCoreApplication app(argc, argv);

    std::printf("=== MTK 协议层测试（假设备）===\n");
    testHandshake();
    testHwCode();
    testReadWrite32();
    testSendDa();
    testDaFile();
    testXflash();
    testRegionMapping();
    testLunMapping();
    testExtractEmi();
    testStorage64AndStreaming();
    testStatusLengths();
    testReadFailures();
    testStreamShortWritesAndCancellation();
    testStorageValidation();
    testLargeStorageStreams();
    testWriteWireAndTail();
    testReadStorageResolution();
    testXmlSession();
    testXmlDa();
    testXmlDaBootSequence();
    testTargetConfig();
    testBromExtended();
    testBromSla();
    testDaPatch();

    std::printf("\n结果：%d 通过 / %d 失败\n", g_pass, g_fail);
    if (g_fail == 0) std::printf("ALL MTK PROTOCOL TESTS PASSED\n");
    return g_fail == 0 ? 0 : 1;
}
