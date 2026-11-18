#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  MtkXmlDa — XML DA 的**高层命令封装**（会话/帧层见 MtkXmlSession）
//
//  🔴 线格式来源：公开协议事实（mtkclient xmlflash 的命令表）。本文件与 .cpp
//     全部独立编写，未移植其任何实现代码 —— 只采用「命令名怎么拼、XML 长什么样」
//     这些协议事实。命令模板见下方每个方法。
//
//  ── 命令体模板（所有命令共用）────────────────────────────────────────────
//    <?xml version="1.0" encoding="utf-8"?>
//    <da><version>1.0</version>
//        <command>CMD:XXX</command>
//        <arg>…<字段>值</字段>…</arg>
//    </da>
//    应答形如 `<host><version>1.0</version><command>CMD:XXX</command><arg>…</arg></host>`
//    或纯文本 `OK` / `OK@0x<len>` / `ERR!xxx`。
//
//  ── 数据文件的抽象：MEM:// 假文件 ────────────────────────────────────────
//    XML DA **不直接在命令里传数据**，而是传「文件引用」：
//      · 读设备 → DA 先回一个 UPLOAD-FILE 命令，告诉主机 target_file 与包长，
//        主机再按包长把数据**读回去**（这是 DA 主动 push，不是主机 pull）；
//      · 写设备 → 主机发「DOWNLOAD-FILE + 数据」，DA 按 packet_length 分块接收。
//    地址用 `MEM://<addr>:<len>` 表示 DA 侧内存窗口。所以读写分区都必须先有一块
//    可用的 DA 内存窗口，实际地址由 DA 通过 UPLOAD-FILE 回来告诉主机。
//
//  🔴 本类实现了**命令层**（能拼出正确的 XML、能正确判定应答），以及 XML DA 的
//     stage-2 引导 bootToXml()（CMD:BOOT-TO + 上传 + 收尾）。**没有接进 UI / MtkWorker**
//     —— 整条文本 DA 路径从未真机验证过，接进界面会让用户以为能用。这个边界是刻意的：
//     命令拼错会让 DA 完全不响应，比不接难查得多。bootDaXml()（MtkDeviceSession）是唯一调用方。
// ─────────────────────────────────────────────────────────────────────────────

#include "kc/mtk/MtkTypes.h"

#include <QByteArray>
#include <QObject>
#include <QString>
#include <QStringList>

#include <cstdint>

class QIODevice;

namespace kc::mtk {

class XmlSession;

/// DA 报上来的存储信息（来自 READ-PARTITION-TABLE / GET-SYS-PROPERTY 等应答）。
struct XmlStorageInfo {
    QString type;             ///< "EMMC" / "UFS" / …（DA 原样的字符串）
    quint64 totalBytes = 0;
    quint64 sectorSize = 0;
    bool valid = false;
};

/// 分区表里的一项（`<pt><name>..</name><start>..</start><size>..</size></pt>`）。
struct XmlPartitionEntry {
    QString name;
    quint64 start = 0;
    quint64 size = 0;
};

class XmlDa : public QObject {
    Q_OBJECT

public:
    /// 🔴 只**借用** XmlSession（会话归 MtkDeviceSession 所有，与 XflashSession 同一规则）。
    explicit XmlDa(XmlSession* session, QObject* parent = nullptr);

    XmlSession* session() const { return m_session; }

    // ── 会话命令 ────────────────────────────────────────────────────────
    /// 🔴 注意：文本 DA 的上线宣告帧是 **DA → 主机**方向的 `CMD:START`（见
    ///    waitForStartAnnouncement()），参考实现从不主动发送 CMD:START。本方法把它
    ///    当成普通命令发出去，**bootDaXml() 不调用它**——只为假设备单测保留。
    /// `CMD:START` —— DA2 起来后的第一件事。应答须为 OK / ACK。
    bool start(QString* error);
    /// `CMD:END` —— 结束当前命令上下文（多数命令的应答以 CMD:END 收尾）。
    bool end(QString* error);
    /// `CMD:CLEAR`。
    bool clear(QString* error);
    /// `CMD:SET-HOST-INFO`，arg 里带一个时间戳（DA 用于日志/回溯）。
    bool setHostInfo(const QString& stamp, QString* error);
    /// `CMD:HOST-SUPPORTED-COMMANDS` —— 告诉 DA 主机支持哪些能力位。
    bool announceHostCapabilities(const QString& capability, QString* error);
    /// 协议事实：工具声明的能力串（DOWNLOAD-FILE / FILE-SYS-OPERATION /
    /// PROGRESS-REPORT / UPLOAD-FILE，均带 ^1）。两条 DA 阶段共用同一串。
    static QString xmlHostCapability();
    /// `CMD:SET-RUNTIME-PARAMETER` —— 会话的第一条命令。initialize_dram=true 时
    /// adv 块带 `<initialize_dram>YES</initialize_dram>`。
    /// 协议事实：本命令的 `<version>` 是 1.1（其余命令是 1.0）。
    bool setRuntimeParameter(bool initializeDram, QString* error);
    /// `CMD:NOTIFY-INIT-HW` —— 通知 DA 开始硬件初始化（空 arg）。
    bool notifyInitHw(QString* error);
    /// 协议事实：文本 DA 从 BROM JUMP_DA 起来后，**设备会自己先发一帧**
    /// `<command>CMD:START</command>` —— 这是文本 DA 的上线宣告（对应 XFlash
    /// 路径那 1 字节 0xC0）。主机必须回一帧 OK 才算握手完成；本函数只负责
    /// 读这一帧并 ack，读到的原文写进 frame（供日志/排错）。
    bool waitForStartAnnouncement(QString* frame, QString* error);
    /// `CMD:BOOT-TO` —— stage-2 引导：主机发 at_address / jmp_address /
    /// source_file=MEM://<固定窗口>:<len>，DA 回 CMD:DOWNLOAD-FILE（带 packet_length）
    /// 后按 XML DA 的数据帧节奏把 da2 整个送进去，收尾依次 读 CMD:END → ack →
    /// 读 CMD:START → ack。
    /// 协议事实：source_file 固定为 `MEM://0x7fe83c09a04c:0x<len>`（参考实现对该
    /// 命令恒用同一窗口，没有按 SoC 变化的证据，照实沿用）。
    bool bootToXml(quint64 addr, const QByteArray& da2, QString* error);
    /// `CMD:SECURITY-SET-FLASH-POLICY` —— 上传**用户自带**的 SLA 签名。
    ///
    /// 🔴 本实现不包含任何 MediaTek SLA 私钥：签名字节完全由调用方提供（出厂
    ///    测试签名 / 用户从授权渠道取得的签名）。本功能不绕过任何校验 —— 签名
    ///    照样会被 DA 校验，错的照样失败（典型表现：DA 报 ERR!…）。
    ///    适用于「DA 强制 SLA 签名、用户手里有对应签名」的合法场景；
    ///    手里没有签名的锁机设备请不要调用 —— 它不会替你绕过。
    ///
    /// 🔴 目前没有 UI 入口：本函数只封装协议能力 + 假设备测试。是否接线进
    ///    界面，取决于真机验证签名格式与 DA 行为之后（见 mtk/experimentalXmlDa）。
    bool uploadSecurityFlashPolicy(const QByteArray& signature, QString* error);

    // ── 查询命令 ────────────────────────────────────────────────────────
    /// `CMD:READ-PARTITION-TABLE`。
    /// 应答是一份 `<partition_table><pt>…</pt>…</partition_table>`，
    /// 本方法负责把它解析成 XmlPartitionEntry 列表。
    bool readPartitionTable(QVector<XmlPartitionEntry>* out, QString* error);

    /// `CMD:GET-SYS-PROPERTY`，按 key 取一个属性值。
    /// 常见 key：`DA.SLA` / `DA.VERSION`。成功时把值写进 *value。
    bool getSysProperty(const QString& key, QString* value, QString* error);

    // ── 分区读写（完整数据帧流程）──────────────────────────────────────
    //
    // ⚠️ `storage` 参数是 **DA 的存储名字符串**（如 `EMMC-USER` / `UFS-LU0`），
    //    不是分区名。XML DA 的 READ-FLASH / WRITE-FLASH 按「存储 + 偏移」定位，
    //    不做"按分区名查找"。用 storageNameForLun() 从 (类型, LUN) 拼出它。
    //
    // 🔴 数据不是塞在 XML 里传的，而是一问一答的流式握手：
    //   读：READ-FLASH → CMD:UPLOAD-FILE → OK@0x<总长> → 逐块读 + 逐块 ACK → 收尾
    //   写：WRITE-FLASH → CMD:DOWNLOAD-FILE(含 packet_length) → OK@0x<总长>
    //       → 每块先 OK@0x0 再发数据帧 → 收尾 CMD:END/CMD:START

    /// 读一段存储到 destination。
    bool readFlash(const QString& storage, quint64 offset, quint64 length,
                   QIODevice* destination, QString* error);

    /// 写一段存储（source 里的数据写到设备）。
    bool writeFlash(const QString& storage, quint64 offset, quint64 length,
                    QIODevice* source, QString* error);

    /// 按 (存储类型, LUN) 拼出 DA 存储名。LUN 越界返回空串。
    ///   eMMC: LUN0 → "EMMC-USER"；LUN1 → "EMMC-BOOT1"；LUN2 → "EMMC-BOOT2"
    ///   UFS : "UFS-LU<lun>"
    static QString storageNameForLun(StorageType type, quint32 lun);

    /// `CMD:REBOOT`，action = "IMMEDIATE" 或 "DISCONNECT"。
    bool reboot(bool disconnect, QString* error);

    // ── 拼装辅助（纯函数，可单测）───────────────────────────────────────
    /// 按上面的模板拼一条完整命令。fields 是**已经是 mark-up 形式**的
    /// `<字段>值</字段>` 片段（用 field() 生成才能保证转义正确）。
    static QString buildCommand(const QString& cmd, const QStringList& fields = QStringList(),
                                const QString& version = QStringLiteral("1.0"));

    /// 构造一个转义正确的 `<name>value</name>` 片段。
    /// 🔴 分区名 / 属性键来自 scatter 或用户输入，含 `&` `<` `>` 会把整条命令变成
    ///    非法 XML —— DA 会直接不认这条命令，而错误信息里看不出是转义问题。
    ///    所以所有要把用户串塞进 XML 的地方**必须**经过它。
    static QString field(const QString& name, const QString& value);

    /// `MEM://<addr>:<len>` 形式的 DA 内存窗口引用。
    static QString memTarget(quint64 addr, quint64 len);

signals:
    void logLine(const QString& level, const QString& message);

private:
    /// 公共「MEM:// 上传」骨架：发命令 → 等 DOWNLOAD-FILE → ACK → OK@0x<len> →
    /// 逐块上传（OK@0x0 许可 / OK 数据块确认）→ 读 CMD:END → ACK → 读 CMD:START → ACK。
    /// 分块受 packet_length 与通道单包上限（maxWritePacket）双重约束。
    /// BOOT-TO（stage-2 引导）与 SECURITY-SET-FLASH-POLICY（SLA 签名）共用。
    bool uploadMemImage(const QString& xml, const QString& what,
                        const QByteArray& blob, QString* error);
    /// 发一条命令的**完整会话**：
    ///   ① sendCommand 读第一帧。`ERR!…` 开头 → 失败（带 DA 原文）；
    ///   ② 第一帧若是带 `<result>OK</result>` 的完整 XML，说明 DA 没发裸 OK 帧，
    ///      把它当"命令结果帧"就地判定、ACK 它，收尾（没有 CMD:START 可等）；
    ///   ③ 常规路径：第一帧 OK → 短窗口读第二帧（CMD:END/CMD:xxx + result）→
    ///      判 resultOk → ACK 它 → 再短窗口读第三帧（CMD:START）→ ACK 它。
    ///   ④ 后两帧读不到（超时/断流）→ **宽容**：记一条 warning，按单帧应答成功
    ///      处理 —— 单帧应答的假设备/旧版 DA 没有这两帧，硬等会把它们全判死；
    ///      帧读到了但带 ERR! → 按失败处理（绝不把"认不出来"当成功）。
    /// 成功时 *response 是第一帧原文。
    bool run(const QString& xml, const QString& what, QString* response, QString* error);

    /// 短窗口读一帧（命令结果/复位帧）。临时把会话超时压到 1.8s；返回 false =
    /// 没等到（这是容忍信号，不是致命错误）。帧边界坏了同样返回 false。
    bool tryReadTail(QString* response, int tailTimeoutMs = 1800);

    XmlSession* m_session = nullptr;
};

} // namespace kc::mtk
