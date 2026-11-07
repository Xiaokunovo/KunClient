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
//  🔴 本类实现了**命令层**（能拼出正确的 XML、能正确判定应答），
//     但**没有接进 UI / MtkWorker** —— 因为真机上的数据帧分块与收尾口径仍需验证。
//     这个边界是刻意的：命令拼错会让 DA 完全不响应，比"没接"难查得多。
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
    /// 发一条命令 → 取应答 → 判定结果。成功时 *response 是应答原文。
    bool run(const QString& xml, const QString& what, QString* response, QString* error);

    XmlSession* m_session = nullptr;
};

} // namespace kc::mtk
