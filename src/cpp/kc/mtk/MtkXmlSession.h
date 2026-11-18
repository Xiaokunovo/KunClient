#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  MtkXmlSession — MTK DA 的 **XML 命令**会话（MTK_DA_v6 体系）
//
//  🔴 线格式来源：公开协议事实（mtkclient 的 xmlflash 命令表 / 包格式），
//     **无代码移植** —— 本文件与 .cpp 全部独立编写，只采用「包头长什么样、
//     命令叫什么、payload 是 XML 文本」这些协议事实。
//
//  🔴 2026-11-05 重大修正：**它不是纯文本流**。
//     早先的骨架按「命令 + NUL / 应答 + NUL」直发直收，是**错的**。真实格式：
//
//        ┌────────── 12 字节包头 ──────────┐┌───── payload ─────┐
//        │ magic 0xFEEEEEEF │ type │ length ││ length 个字节     │
//        └────────── <III 小端 ───────────┘└──────────────────┘
//
//     **与 XFlash 共用同一套包头**，差别只在 payload：XFlash 放二进制命令字，
//     XML DA 放 `<da><version>1.0</version><command>CMD:XXX</command>…</da>` 文本
//     并以 NUL 结尾。所以「XML DA 是另一套协议栈」只对**高层命令**成立，
//     传输层是共用的 —— 这也是为什么本类与 XflashSession 能共用同一个 ITransport。
//
//     type（datatype）两种：
//       · ProtocolFlow(1) = 应答，本类要的东西；
//       · Message(2)      = DA 日志，多 4 字节优先级，**必须整段消费后跳过**，
//                           否则下一帧会从日志中间开始，全线错位。
//
//  与 XFlash 会话的分工：
//    · MtkXflash（二进制命令）：READ_DATA / WRITE_DATA / FORMAT …
//    · 本类（XML 命令）：READ-PARTITION / WRITE-FLASH / READ-PARTITION-TABLE …
//
//  ✅ 本类覆盖：帧收发（含 Message 包跳过）、字段提取、结果判定。
//  ✅ 高层命令见 MtkXmlDa（由本类拼装具体 XML）。
// ─────────────────────────────────────────────────────────────────────────────

#include <QByteArray>
#include <QObject>
#include <QString>

#include <functional>

namespace kc::mtk {

class ITransport;

/// 单帧超时（毫秒）。与 XFlash 的 kFrameTimeoutMs 同口径。
constexpr int kXmlFrameTimeoutMs = 5000;

/// 单帧 payload 上限。分区表应答可能上百 KB，给 8 MiB 足够且能挡住坏长度。
constexpr int kXmlMaxFrameBytes = 8 * 1024 * 1024;

/// 12 字节包头：magic / datatype / length，全部小端。
constexpr int kXmlPacketHeaderLen = 12;
constexpr quint32 kXmlPacketMagic = 0xFEEEEEEF;

/// datatype 取值（与 XFlash 的同名常量语义一致）。
constexpr quint32 kXmlDataTypeFlow = 1;      ///< ProtocolFlow：命令/应答
constexpr quint32 kXmlDataTypeMessage = 2;   ///< Message：DA 日志（多 4 字节优先级）

/// 文本 payload 的结尾符。XML DA 的 payload 以 NUL 收尾。
constexpr char kXmlTerminator = '\0';

class XmlSession : public QObject {
    Q_OBJECT

public:
    using CancelFn = std::function<bool()>;

    /// 🔴 **不持有** transport 的所有权（与 XflashSession 同一条规则）：
    ///    DA 通道归 BromSession 所有，换口由 MtkDeviceSession 负责。
    explicit XmlSession(ITransport* transport, QObject* parent = nullptr);

    void setCancelFn(CancelFn fn) { m_cancel = std::move(fn); }

    /// 单帧超时（毫秒）。默认 kXmlFrameTimeoutMs；单测用它把"设备沉默"的用例压到毫秒级。
    void setTimeoutMs(int ms);
    int timeoutMs() const { return m_timeoutMs; }
    /// 通道单包上限（0 = 未知/不限）。XmlDa 分块必须按它切，不能只看 DA 报的
    /// packet_length —— LibUsb 直连的 bulk 端点可能比 0x1000 小，超包长会被
    /// sendDataPacket 拒收。
    int maxWritePacket() const;

    ITransport* transport() const { return m_tp; }

    /// 帧边界是否仍然可信。为 false 后 sendCommand 一律直接失败 —— 与
    /// XflashSession::isUsable 同一套纪律：帧边界一旦坏了，继续发命令只会把错误
    /// 叠加成"设备不说话"。
    /// 🔴 见 .cpp 的判定口径：**吃进过半帧**（或写失败）才置 false；
    ///    一个字节都没收到的纯超时**不**置 false —— 流里没留下任何残帧，
    ///    帧边界仍然干净，不该因为设备慢就要求用户重新插拔。
    bool isUsable() const { return m_usable; }

    /// 发一条文本命令并读回一帧应答。
    /// @param cmd      命令体（**不含**结尾 NUL；带了也容忍，本函数会先削掉）
    /// @param response 成功时写入应答文本（已去掉结尾 NUL）；可为 nullptr
    /// @param error    失败时写入可读原因；可为 nullptr
    /// @return 是否收到一帧完整应答
    bool sendCommand(const QString& cmd, QString* response, QString* error);

    /// 从应答里取 `<field>值</field>` 的文本（已 trim）。
    ///   字段名整词匹配（取 `size` 不会命中 `<size_x>`）、大小写不敏感；
    ///   带属性的元素（`<size unit="KB">1024</size>`）也能取；
    ///   没有该字段 / 元素未闭合 / 自闭合 → 返回空串（**不瞎猜**）。
    static QString fieldValue(const QString& response, const QString& field);

    /// 判定应答结果：
    ///   · `result=OK`（或 `<result>OK</result>`）→ true；
    ///   · `result=ERR!xxx` / 应答以 `ERR!` 开头 → false，*detail 写 DA 给的原因；
    ///   · 裸 `ACK` 应答 → true；
    ///   · 其它任何认不出来的应答 → false + *detail（🔴 绝不把"读不懂"当成功）。
    /// TODO：`<response result="OK">` 这种**属性式**写法未获公开资料确认，
    ///       当前不认（会按上面最后一条返回 false），需要真机抓包后再支持。
    static bool resultOk(const QString& response, QString* detail);

    // ── 数据帧层原语（读/写分区用）────────────────────────────────────────
    //
    //  XML DA 的数据**不是**塞在 XML 里传的，而是一问一答的流式握手：
    //
    //   写（主机 → DA）：
    //     host: WRITE-FLASH 命令
    //     da:   <command>CMD:DOWNLOAD-FILE</command>…<packet_length>0x1000</packet_length>
    //     host: OK@0x<总长>          ← ackValue(length)
    //     da:   OK
    //     loop 每块：
    //       host: OK@0x0             ← ackValue(0)，"我要发下一块了"
    //       da:   OK
    //       host: <12 字节包头 + 数据块>   ← sendDataPacket()
    //       da:   OK
    //
    //   读（DA → 主机）：
    //     host: READ-FLASH 命令
    //     da:   <command>CMD:UPLOAD-FILE</command>…
    //     host: (读一帧) 期望 OK@0x<总长>
    //     host: OK                    ← ack()
    //     da:   OK
    //     host: OK                    ← ack()
    //     loop 每块：readDataPacket() 读一块，然后 ack() 再读一帧 OK
    //     host: OK                    ← 收尾 ack

    /// 发一个裸文本帧（不加 XML 外壳）。用于 `OK` / `OK@0x…` 这类握手应答。
    /// 数据帧层必须用它 —— 那些应答本身就是协议词汇，不是 XML 命令。
    bool sendText(const QString& text, QString* error);

    /// 发 `OK`（裸帧）。
    bool ack(QString* error);
    /// 发 `OK@0x<hex>`（裸帧），用于宣告本次数据传输的总长度。
    bool ackValue(quint64 value, QString* error);

    /// 读一个**数据包**（12 字节包头 + 原始 payload），**不做任何文本处理**
    /// —— 二进制数据里的 0x00 是有效内容，绝不能像文本帧那样削尾。
    /// @param out   原始 payload（长度由包头 length 决定）
    /// @param error 失败原因
    bool readDataPacket(QByteArray* out, QString* error);

    /// 发一个数据包（12 字节包头 + 原始 payload）。
    /// 🔴 单包不能超过 maxWritePacket()，调用方负责分块 —— 本函数只做发送。
    bool sendDataPacket(const QByteArray& payload, QString* error);

    /// 从应答里取 `<command>` 的值（如 `CMD:START` / `CMD:UPLOAD-FILE`）。
    /// 与 fieldValue 不同：它只认**第一个** command 元素，因为一条应答里
    /// 同时可能出现"当前命令"和"下一阶段命令"。
    static QString commandOf(const QString& response);

    /// 再读一帧应答（不发送任何东西）。
    /// 数据握手是多帧的：`OK` → `CMD:UPLOAD-FILE` → `OK@0x…` → `OK` …
    /// sendCommand 只读第一帧，后续帧靠本函数推进。
    bool readResponse(QString* response, QString* error);

signals:
    void logLine(const QString& level, const QString& message);

private:
    bool cancelled() const { return m_cancel && m_cancel(); }

    /// 读一帧：12 字节包头 + payload，跳过 Message 日志包。
    /// @param out       payload（文本帧会削掉结尾 NUL；数据帧请用 readDataPacket）
    /// @param rawData   true = 当数据帧处理（不削 NUL、不跳过 Message）
    bool readFrame(QByteArray* out, QString* error, bool rawData = false);

    ITransport* m_tp = nullptr;
    CancelFn m_cancel;
    int m_timeoutMs = kXmlFrameTimeoutMs;
    bool m_usable = true;
};

} // namespace kc::mtk
