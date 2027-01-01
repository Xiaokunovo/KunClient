//! `xml_da` — XML DA 的**高层命令封装**（会话/帧层见 [`crate::xml_session`]）。
//!
//! 对应 C++ 的 `MtkXmlDa.h/.cpp`。
//!
//! 🔴 线格式来源：公开协议事实（mtkclient xmlflash 的命令表）。命令模板：
//!
//!   <?xml version="1.0" encoding="utf-8"?>
//!   <da><version>1.0</version><command>CMD:XXX</command><arg>…</arg></da>
//!   应答形如 `<host><version>1.0</version><command>CMD:XXX</command><arg>…</arg></host>`
//!   或纯文本 `OK` / `OK@0x<len>` / `ERR!xxx`。
//!
//! ── 数据文件的抽象：MEM:// 假文件 ────────────────────────────────────────
//!    XML DA **不直接在命令里传数据**，而是传「文件引用」：读设备时 DA 先回一个
//!    UPLOAD-FILE 命令告诉主机 target_file 与包长，主机再按包长把数据**读回去**；
//!    写设备时主机发「DOWNLOAD-FILE + 数据」，DA 按 packet_length 分块接收。
//!    地址用 `MEM://<addr>:<len>` 表示 DA 侧内存窗口。
//!
//! 🔴 本类实现了**命令层**（能拼出正确的 XML、能正确判定应答），以及 XML DA 的
//!    stage-2 引导 boot_to_xml()。SLA 签名前置在 upload_security_flash_policy()
//!    里，签名字节**完全由调用方提供** —— 本实现不包含任何 MediaTek SLA 私钥。
//!
//! 读写分区都必须先有一块可用的 DA 内存窗口，实际地址由 DA 通过 UPLOAD-FILE 回来告诉主机。

use std::io::{Read, Write};

use kun_core::{Error, Result};

use crate::scatter::parse_int_base0;
use crate::types::StorageType;
use crate::xml_session::XmlSession;

/// DA 报上来的存储信息（来自 READ-PARTITION-TABLE / GET-SYS-PROPERTY 等应答）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct XmlStorageInfo {
    /// "EMMC" / "UFS" / …（DA 原样的字符串）。
    pub r#type: String,
    pub total_bytes: u64,
    pub sector_size: u64,
    pub valid: bool,
}

/// 分区表里的一项（`<pt><name>..</name><start>..</start><size>..</size></pt>`）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct XmlPartitionEntry {
    pub name: String,
    pub start: u64,
    pub size: u64,
}

/// XML DA 命令层。**借用** [`XmlSession`]（会话归 device_session 所有，与 XflashSession 同一规则）。
pub struct XmlDa<'a> {
    session: &'a mut XmlSession,
}

/// 转义 XML 文本节点里不能出现的字符。命令里的分区名来自 scatter / 用户输入，
/// 含 `&` 或 `<` 会把整条命令变成非法 XML，DA 直接不认。
fn xml_escape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

/// 找 `<tag …>` 的**开标签**起点（大小写不敏感、整词匹配）。
/// 与 XmlSession::field_value 同一套「整词」纪律：找 `<size` 不能命中 `<size_x>`。
fn find_open_tag(text: &str, tag: &str, from: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let needle = format!("<{tag}");
    let mut at = from;
    loop {
        let needle_lower: Vec<u8> = needle.bytes().map(|b| b.to_ascii_lowercase()).collect();
        let found = (at..=bytes.len().checked_sub(needle.len())?).find(|&i| {
            bytes[i..i + needle.len()]
                .iter()
                .map(|b| b.to_ascii_lowercase())
                .eq(needle_lower.iter().copied())
        })?;
        let next = found + needle.len();
        if next >= bytes.len() {
            return None;
        }
        let ch = bytes[next];
        if ch == b'>' || ch == b'/' || ch.is_ascii_whitespace() {
            return Some(found);
        }
        at = found + 1;
    }
}

impl<'a> XmlDa<'a> {
    pub fn new(session: &'a mut XmlSession) -> Self {
        Self { session }
    }

    // ── 命令拼装 ──────────────────────────────────────────────────────────

    /// 按上面的模板拼一条完整命令。fields 是**已经是 mark-up 形式**的
    /// `<字段>值</字段>` 片段（用 [`Self::field`] 生成才能保证转义正确）。
    pub fn build_command(cmd: &str, fields: &[String], version: &str) -> String {
        // 模板（固定顺序，公开协议事实）
        let mut xml = format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?><da><version>{}</version><command>CMD:{}</command>",
            xml_escape(version),
            xml_escape(cmd)
        );
        if !fields.is_empty() {
            xml.push_str("<arg>");
            for field in fields {
                xml.push_str(field); // 已是 <k>v</k> 形式
            }
            xml.push_str("</arg>");
        }
        xml.push_str("</da>");
        xml
    }

    /// 构造一个转义正确的 `<name>value</name>` 片段。
    /// 🔴 分区名 / 属性键来自 scatter 或用户输入，含 `&` `<` `>` 会把整条命令变成
    ///    非法 XML —— 所有要把用户串塞进 XML 的地方**必须**经过它。
    pub fn field(name: &str, value: &str) -> String {
        format!("<{name}>{}</{name}>", xml_escape(value))
    }

    /// `MEM://<addr>:<len>` 形式的 DA 内存窗口引用。
    pub fn mem_target(addr: u64, len: u64) -> String {
        format!("MEM://0x{addr:x}:0x{len:x}")
    }

    /// 协议事实：工具声明的能力串（DOWNLOAD-FILE / FILE-SYS-OPERATION /
    /// PROGRESS-REPORT / UPLOAD-FILE，均带 ^1）。两条 DA 阶段共用同一串。
    pub fn xml_host_capability() -> String {
        "CMD:DOWNLOAD-FILE^1@CMD:FILE-SYS-OPERATION^1@CMD:PROGRESS-REPORT^1@CMD:UPLOAD-FILE^1@"
            .to_string()
    }

    // ── 公共发送 / 判定 ────────────────────────────────────────────────────

    /// 短窗口读一帧（命令结果/复位帧）。临时把会话超时压到 tail_timeout_ms；返回 false =
    /// 没等到（这是容忍信号，不是致命错误）。帧边界坏了同样返回 false。
    fn try_read_tail(&mut self, tail_timeout_ms: u64) -> Option<String> {
        let saved = self.session.timeout_ms();
        self.session.set_timeout_ms(tail_timeout_ms);
        let result = self.session.read_response();
        self.session.set_timeout_ms(saved);
        result.ok()
    }

    /// 发一条命令的**完整会话**：
    ///   ① send_command 读第一帧。`ERR!…` 开头 → 失败（带 DA 原文）；
    ///   ② 第一帧若是带 `<result>OK</result>` 的完整 XML，说明 DA 没发裸 OK 帧，
    ///      把它当"命令结果帧"就地判定、ACK 它，收尾（没有 CMD:START 可等）；
    ///   ③ 常规路径：第一帧 OK → 短窗口读第二帧（CMD:END/CMD:xxx + result）→
    ///      判 result_ok → ACK 它 → 再短窗口读第三帧（CMD:START）→ ACK 它。
    ///   ④ 后两帧读不到（超时/断流）→ **宽容**：记一条 warning，按单帧应答成功
    ///      处理 —— 单帧应答的假设备/旧版 DA 没有这两帧，硬等会把它们全判死；
    ///      帧读到了但带 ERR! → 按失败处理（绝不把"认不出来"当成功）。
    /// 成功时 `response` 返回第一帧原文。
    fn run(&mut self, xml: &str, what: &str) -> Result<String> {
        let resp = self.session.send_command(xml).map_err(|e| {
            if e.message.is_empty() {
                Error::protocol(format!("{what}：发送失败"))
            } else {
                e
            }
        })?;

        let first = resp.trim().to_string();
        // 帧 1 就报错 —— 失败快路径（把 DA 原文带出去）。
        if first.len() >= 4 && first.as_bytes()[..4].eq_ignore_ascii_case(b"ERR!") {
            let reason = first[4..].trim();
            let out = Error::protocol(format!(
                "{what}：DA 报错：{}",
                if reason.is_empty() { "ERR!（未给原因）" } else { reason }
            ));
            self.session.emit_log("error", format!("{what} 失败：{first}"));
            return Err(out);
        }
        // 裸 OK / ACK —— 单帧应答的开始；后面还有命令结果帧 + 复位帧。
        let bare_first = first.eq_ignore_ascii_case("OK") || first.eq_ignore_ascii_case("ACK");
        if !bare_first {
            // DA 没发裸 OK，而是直接回了完整 XML（带 <result>）——就地判定，
            // 帧已经消费干净，没有残帧会污染下一条命令。
            return match XmlSession::result_ok(&resp) {
                Ok(()) => Ok(resp),
                Err(e) => {
                    let detail = e.message.clone();
                    self.session.emit_log("error", format!("{what} 失败：{detail}"));
                    if detail.is_empty() {
                        Err(Error::protocol(format!("{what}：DA 拒绝了这条命令")))
                    } else {
                        Err(Error::protocol(format!("{what}：{detail}")))
                    }
                }
            };
        }

        // 帧 2：命令结果帧（CMD:END 等）。短窗口——读不到 = 单帧应答（假设备/旧 DA），
        // 容忍并视为成功（没有残帧污染下一条命令）；帧读到了却是 ERR! → 失败。
        let t1 = match self.try_read_tail(1800) {
            Some(tail1) => tail1.trim().to_string(),
            None => {
                self.session.emit_log("info", format!("{what}：DA 未发送命令结果帧，按单帧应答处理"));
                return Ok(resp);
            }
        };
        if let Some(err_at) = find_ascii_ci(&t1, "ERR!") {
            let reason = t1[err_at + 4..].trim();
            let detail = if reason.is_empty() {
                t1.chars().take(120).collect::<String>()
            } else {
                reason.to_string()
            };
            self.session.emit_log("error", format!("{what} 失败：{t1}"));
            return Err(Error::protocol(format!("{what}：DA 报错：{detail}")));
        }
        // 协议：主机 ACK 命令结果帧。
        self.session.ack()?;

        // 帧 3：CMD:START 复位帧（可选）。协议：主机 ACK 之。
        if let Some(tail2) = self.try_read_tail(1800) {
            let t2 = tail2.trim().to_string();
            if let Some(err_at2) = find_ascii_ci(&t2, "ERR!") {
                let reason: String = t2[err_at2 + 4..].trim().chars().take(120).collect();
                return Err(Error::protocol(format!("{what}：DA 复位帧报错：{reason}")));
            }
            self.session.ack()?;
        }
        Ok(resp)
    }

    // ── 会话命令 ──────────────────────────────────────────────────────────

    /// 🔴 注意：文本 DA 的上线宣告帧是 **DA → 主机**方向的 `CMD:START`（见
    ///    wait_for_start_announcement()），参考实现从不主动发送 CMD:START。本方法把它
    ///    当成普通命令发出去，**boot_da_xml() 不调用它**——只为假设备单测保留。
    /// `CMD:START` —— DA2 起来后的第一件事。应答须为 OK / ACK。
    pub fn start(&mut self) -> Result<()> {
        self.run(&Self::build_command("START", &[], "1.0"), "开始 XML DA 会话").map(|_| ())
    }

    /// `CMD:END` —— 结束当前命令上下文（多数命令的应答以 CMD:END 收尾）。
    pub fn end(&mut self) -> Result<()> {
        self.run(&Self::build_command("END", &[], "1.0"), "结束 XML DA 命令上下文").map(|_| ())
    }

    /// `CMD:CLEAR`。
    pub fn clear(&mut self) -> Result<()> {
        self.run(&Self::build_command("CLEAR", &[], "1.0"), "擦除").map(|_| ())
    }

    /// `CMD:SET-HOST-INFO`，arg 里带一个时间戳（DA 用于日志/回溯）。
    pub fn set_host_info(&mut self, stamp: &str) -> Result<()> {
        let fields = [Self::field("info", stamp)];
        self.run(&Self::build_command("SET-HOST-INFO", &fields, "1.0"), "上报主机信息").map(|_| ())
    }

    /// `CMD:HOST-SUPPORTED-COMMANDS` —— 告诉 DA 主机支持哪些能力位。
    pub fn announce_host_capabilities(&mut self, capability: &str) -> Result<()> {
        let fields = [Self::field("host_capability", capability)];
        self.run(
            &Self::build_command("HOST-SUPPORTED-COMMANDS", &fields, "1.0"),
            "上报主机能力",
        )
        .map(|_| ())
    }

    /// `CMD:SET-RUNTIME-PARAMETER` —— 会话的第一条命令。initialize_dram=true 时
    /// adv 块带 `<initialize_dram>YES</initialize_dram>`。
    /// 协议事实：本命令的 `<version>` 是 1.1（其余命令是 1.0）。
    pub fn set_runtime_parameter(&mut self, initialize_dram: bool) -> Result<()> {
        let dram = if initialize_dram { "YES" } else { "NO" };
        // 协议事实：本命令的 <version> 固定为 1.1（其余命令是 1.0）。
        let xml = format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?><da><version>1.1</version><command>CMD:SET-RUNTIME-PARAMETER</command><arg>{checksum}{battery}{loglevel}{channel}{os}</arg><adv>{dram}</adv></da>",
            checksum = Self::field("checksum_level", "NONE"),
            battery = Self::field("battery_exist", "AUTO-DETECT"),
            loglevel = Self::field("da_log_level", "INFO"),
            channel = Self::field("log_channel", "UART"),
            os = Self::field("system_os", "LINUX"),
            dram = Self::field("initialize_dram", dram),
        );
        self.run(&xml, "设置 DA 运行参数").map(|_| ())
    }

    /// `CMD:NOTIFY-INIT-HW` —— 通知 DA 开始硬件初始化（空 arg）。
    pub fn notify_init_hw(&mut self) -> Result<()> {
        self.run(&Self::build_command("NOTIFY-INIT-HW", &[], "1.0"), "通知 DA 硬件初始化").map(|_| ())
    }

    /// 协议事实：文本 DA 从 BROM JUMP_DA 起来后，**设备会自己先发一帧**
    /// `<command>CMD:START</command>` —— 这是文本 DA 的上线宣告（对应 XFlash
    /// 路径那 1 字节 0xC0）。主机必须回一帧 OK 才算握手完成；本函数只负责
    /// 读这一帧并 ack，读到的原文返回（供日志/排错）。
    pub fn wait_for_start_announcement(&mut self) -> Result<String> {
        let announcement = self.session.read_response().map_err(|e| {
            if e.message.is_empty() {
                Error::timeout("DA 起来后未等到 CMD:START 上线宣告帧")
            } else {
                e
            }
        })?;
        let cmd = XmlSession::command_of(&announcement);
        if !cmd.to_uppercase().contains("START") {
            return Err(Error::protocol(format!(
                "DA 起来后发的不是 CMD:START（收到：{}）——按协议中止，不猜下一步该发什么",
                announcement.chars().take(160).collect::<String>()
            )));
        }
        // 协议：主机收到上线宣告帧后必须回一帧 OK。
        self.session.ack()?;
        Ok(announcement)
    }

    /// `CMD:BOOT-TO` —— stage-2 引导：主机发 at_address / jmp_address /
    /// source_file=MEM://<固定窗口>:<len>，DA 回 CMD:DOWNLOAD-FILE（带 packet_length）
    /// 后按 XML DA 的数据帧节奏把 da2 整个送进去，收尾依次 读 CMD:END → ack →
    /// 读 CMD:START → ack。
    /// 协议事实：source_file 固定为 `MEM://0x7fe83c09a04c:0x<len>`（参考实现对该
    /// 命令恒用同一窗口，没有按 SoC 变化的证据，照实沿用）。
    pub fn boot_to_xml(&mut self, addr: u64, da2: &[u8]) -> Result<()> {
        if da2.is_empty() {
            return Err(Error::invalid_input("引导 DA2：DA2 数据为空"));
        }
        // 协议事实：source_file 固定为 DA 侧 MEM:// 窗口地址 0x7fe83c09a04c（参考实现对
        // 该命令恒用同一窗口，没有随 SoC 变化的证据，照实沿用；改成别的地址只会破坏
        // 协议一致性）。
        let source = format!("MEM://0x7fe83c09a04c:0x{:x}", da2.len());
        let fields = [
            format!("<at_address>0x{addr:x}</at_address>"),
            format!("<jmp_address>0x{addr:x}</jmp_address>"),
            Self::field("source_file", &source),
        ];
        let xml = Self::build_command("BOOT-TO", &fields, "1.0");
        self.upload_mem_image(&xml, "引导 DA2", da2)?;
        self.session.emit_log("success", format!("DA2 已上线（{} 字节 @0x{addr:08X}）", da2.len()));
        Ok(())
    }

    /// `CMD:SECURITY-SET-FLASH-POLICY` —— 上传**用户自带**的 SLA 签名。
    ///
    /// 🔴 本实现不包含任何 MediaTek SLA 私钥：签名字节完全由调用方提供（出厂
    ///    测试签名 / 用户从授权渠道取得的签名）。本功能不绕过任何校验 —— 签名
    ///    照样会被 DA 校验，错的照样失败（典型表现：DA 报 ERR!…）。
    ///    适用于「DA 强制 SLA 签名、用户手里有对应签名」的合法场景；
    ///    手里没有签名的锁机设备请不要调用 —— 它不会替你绕过。
    pub fn upload_security_flash_policy(&mut self, signature: &[u8]) -> Result<()> {
        if signature.is_empty() {
            return Err(Error::invalid_input("上传 SLA 签名：签名数据为空"));
        }
        if signature.len() > 0x10000 {
            return Err(Error::invalid_input(format!(
                "上传 SLA 签名：签名超过 64 KiB（{} 字节），不像有效签名，拒绝发送",
                signature.len()
            )));
        }
        // 协议事实：SECURITY-SET-FLASH-POLICY 用 MEM://0x8000000 作为 DA 侧签名窗口
        //（参考实现对该命令恒用同一窗口；签名字节完全由调用方提供，本实现不包含
        // 任何 MediaTek SLA 私钥 —— 上传的签名照样要过 DA 校验，错的照样失败）。
        let source = format!("MEM://0x8000000:0x{:x}", signature.len());
        let fields = [Self::field("source_file", &source)];
        let xml = Self::build_command("SECURITY-SET-FLASH-POLICY", &fields, "1.0");
        self.upload_mem_image(&xml, "上传 SLA 签名", signature)
    }

    // ── 查询命令 ──────────────────────────────────────────────────────────

    /// `CMD:READ-PARTITION-TABLE`。
    /// 应答是一份 `<partition_table><pt>…</pt>…</partition_table>`，
    /// 本方法负责把它解析成 [`XmlPartitionEntry`] 列表。
    pub fn read_partition_table(&mut self) -> Result<Vec<XmlPartitionEntry>> {
        let resp = self.run(
            &Self::build_command("READ-PARTITION-TABLE", &[], "1.0"),
            "读取分区表",
        )?;

        // 解析 `<pt><name>..</name><start>0x..</start><size>0x..</size></pt>`
        let mut parsed = Vec::new();
        let mut from = 0usize;
        while let Some(pt) = find_open_tag(&resp, "pt", from) {
            let end_marker = "</pt>";
            let Some(pt_end) = find_ascii_ci(&resp[pt..], end_marker).map(|o| pt + o) else {
                break;
            };
            let block = &resp[pt..pt_end];

            let name = XmlSession::field_value(block, "name").trim().to_string();
            let start_text = XmlSession::field_value(block, "start").trim().to_string();
            let size_text = XmlSession::field_value(block, "size").trim().to_string();
            let start = parse_int_base0(&start_text).unwrap_or(0);
            let size = parse_int_base0(&size_text).unwrap_or(0);
            if !name.is_empty() {
                parsed.push(XmlPartitionEntry { name, start, size });
            }
            from = pt_end + end_marker.len();
        }

        if parsed.is_empty() {
            // 应答合法但里面没有分区 —— 要么 DA 用别的字段名，要么这个 LUN 没表。
            // 不当传输失败，交给调用方判断；留一条日志便于排查。
            self.session.emit_log(
                "warning",
                "分区表应答里没有解析到 <pt> 项（DA 可能用了不同字段名）",
            );
        }
        Ok(parsed)
    }

    /// `CMD:GET-SYS-PROPERTY`，按 key 取一个属性值。
    /// 常见 key：`DA.SLA` / `DA.VERSION`。成功时把值返回。
    pub fn get_sys_property(&mut self, key: &str) -> Result<String> {
        let fields = [Self::field("key", key)];
        let resp = self.run(
            &Self::build_command("GET-SYS-PROPERTY", &fields, "1.0"),
            &format!("读取属性 {key}"),
        )?;
        // 属性值可能放在 <value> 里，也可能直接是 OK@… 之类的裸文本 ——
        // 先找 <value>，找不到就把整条应答（去掉 OK 前缀）当值。
        let mut got = XmlSession::field_value(&resp, "value").trim().to_string();
        if got.is_empty() {
            got = resp.trim().to_string();
            if got.len() >= 3 && got.as_bytes()[..3].eq_ignore_ascii_case(b"OK@") {
                got = got[3..].trim().to_string();
            } else if got.eq_ignore_ascii_case("OK") {
                got.clear();
            }
        }
        Ok(got)
    }

    /// `CMD:REBOOT`，action = "IMMEDIATE" 或 "DISCONNECT"。
    pub fn reboot(&mut self, disconnect: bool) -> Result<()> {
        let action = if disconnect { "DISCONNECT" } else { "IMMEDIATE" };
        let fields = [format!("<action>{action}</action>")];
        let what = if disconnect { "重启并断开" } else { "重启" };
        self.run(&Self::build_command("REBOOT", &fields, "1.0"), what).map(|_| ())
    }

    // ── 分区读写（完整数据帧流程）─────────────────────────────────────────
    //
    // ⚠️ `storage` 参数是 **DA 的存储名字符串**（如 `EMMC-USER` / `UFS-LU0`），
    //    不是分区名。XML DA 的 READ-FLASH / WRITE-FLASH 按「存储 + 偏移」定位，
    //    不做"按分区名查找"。用 storage_name_for_lun() 从 (类型, LUN) 拼出它。

    /// 读一段存储并写入 destination。返回实际读取的字节数。
    /// 数据流握手：READ-FLASH → CMD:UPLOAD-FILE → OK@0x<总长> → 逐块读 + 逐块 ACK → 收尾
    pub fn read_flash(
        &mut self,
        storage: &str,
        offset: u64,
        length: u64,
        destination: &mut dyn Write,
    ) -> Result<u64> {
        if length == 0 {
            return Err(Error::invalid_input("读存储：长度为 0"));
        }

        // ① 发 READ-FLASH。`noack=true` 语义：DA 先回一个 "OK"，真正的命令结果
        //    （CMD:UPLOAD-FILE + packet_length）是**下一帧**。
        let fields = [
            Self::field("partition", storage),
            format!("<offset>0x{offset:x}</offset>"),
            format!("<length>0x{length:x}</length>"),
            "<target_file>ROM_0</target_file>".to_string(),
        ];
        self.session
            .send_command(&Self::build_command("READ-FLASH", &fields, "1.0"))
            .map_err(|e| {
                if e.message.is_empty() {
                    Error::protocol("读存储：READ-FLASH 发送失败")
                } else {
                    e
                }
            })?;

        // ② 取命令结果：期望 CMD:UPLOAD-FILE。
        let cmd_resp = self.session.read_response().map_err(|e| {
            if e.message.is_empty() {
                Error::timeout("读存储：未收到命令结果")
            } else {
                e
            }
        })?;
        let cmd = XmlSession::command_of(&cmd_resp);
        if !cmd.to_uppercase().contains("UPLOAD-FILE") {
            let detail = XmlSession::result_ok(&cmd_resp)
                .err()
                .map(|e| e.message)
                .unwrap_or_else(|| cmd_resp.chars().take(120).collect());
            return Err(Error::protocol(format!(
                "读存储：DA 未进入数据传输（命令={}，结果={}）",
                if cmd.is_empty() { "?" } else { &cmd },
                detail
            )));
        }

        // ③ 期望 `OK@0x<总长>`：DA 告诉我们这次要推多少字节。
        let len_resp = self.session.read_response().map_err(|e| {
            if e.message.is_empty() {
                Error::timeout("读存储：未收到长度宣告")
            } else {
                e
            }
        })?;
        let len_trim = len_resp.trim();
        if len_trim.len() < 3 || !len_trim.as_bytes()[..3].eq_ignore_ascii_case(b"OK@") {
            return Err(Error::protocol(format!(
                "读存储：长度宣告格式异常（{}）",
                len_resp.chars().take(80).collect::<String>()
            )));
        }
        let total = parse_int_base0(len_trim[3..].trim()).ok_or_else(|| {
            Error::protocol(format!(
                "读存储：长度宣告解析失败（{}）",
                len_resp.chars().take(80).collect::<String>()
            ))
        })?;

        // ④ 回 ACK，等 DA 的 OK，再 ACK 表示开始收。
        self.session.ack()?;
        let ready = self.session.read_response().map_err(|e| {
            if e.message.is_empty() {
                Error::timeout("读存储：等待 DA 就绪失败")
            } else {
                e
            }
        })?;
        if !is_ok_response(&ready) {
            return Err(Error::protocol(format!(
                "读存储：DA 未就绪（{}）",
                ready.chars().take(80).collect::<String>()
            )));
        }
        self.session.ack()?;

        // ⑤ 逐块收数据。每块之后：ACK → 等 OK → （下一轮）。
        let mut received: u64 = 0;
        while received < total {
            let chunk = self.session.read_data_packet().map_err(|e| {
                if e.message.is_empty() {
                    Error::protocol("读存储：数据包读取失败")
                } else {
                    e
                }
            })?;
            if chunk.is_empty() {
                return Err(Error::protocol("读存储：收到空数据包"));
            }
            if received + chunk.len() as u64 > total {
                // 多给了 = 对帧边界的理解有偏差，必须停下而不是截断吞掉。
                return Err(Error::protocol(format!(
                    "读存储：数据超出宣告长度（已收 {} / 宣告 {}）",
                    received + chunk.len() as u64,
                    total
                )));
            }
            destination
                .write_all(&chunk)
                .map_err(|e| Error::io(format!("读存储：写入输出设备失败：{e}")))?;
            received += chunk.len() as u64;

            // 每块之后 ACK，并等 DA 的 OK。
            self.session.ack()?;
            if received < total {
                let ok_resp = self.session.read_response().map_err(|e| {
                    if e.message.is_empty() {
                        Error::timeout("读存储：等块确认失败")
                    } else {
                        e
                    }
                })?;
                if !is_ok_response(&ok_resp) {
                    return Err(Error::protocol(format!(
                        "读存储：DA 未确认数据块（{}）",
                        ok_resp.chars().take(80).collect::<String>()
                    )));
                }
            }
        }

        // ⑥ 收尾 ACK，然后读 DA 的结束命令（期望 CMD:END → CMD:START）。
        self.session.ack()?;
        if let Ok(end_resp) = self.session.read_response() {
            let end_cmd = XmlSession::command_of(&end_resp);
            if !end_cmd.is_empty()
                && !end_cmd.to_uppercase().contains("END")
                && !end_cmd.to_uppercase().contains("START")
            {
                self.session.emit_log(
                    "warning",
                    format!("读存储：收尾命令为 {end_cmd}（期望 CMD:END/CMD:START）"),
                );
            }
        } else {
            self.session.emit_log("warning", "读存储：未收到结束命令（CMD:END）");
        }
        self.session.emit_log(
            "info",
            format!("读存储完成：{storage} @0x{offset:x}，{received} 字节"),
        );
        Ok(received)
    }

    /// 写一段存储（source 里的数据写到设备）。返回实际写入的字节数。
    /// 数据流握手：WRITE-FLASH → CMD:DOWNLOAD-FILE(含 packet_length) → OK@0x<总长>
    ///    → 每块先 OK@0x0 再发数据帧 → 收尾 CMD:END/CMD:START
    pub fn write_flash(
        &mut self,
        storage: &str,
        offset: u64,
        length: u64,
        source: &mut dyn Read,
    ) -> Result<u64> {
        if length == 0 {
            return Err(Error::invalid_input("写存储：长度为 0"));
        }

        let fields = [
            Self::field("partition", storage),
            format!("<offset>0x{offset:x}</offset>"),
            Self::field("source_file", &Self::mem_target(0, length)),
        ];
        self.session
            .send_command(&Self::build_command("WRITE-FLASH", &fields, "1.0"))
            .map_err(|e| {
                if e.message.is_empty() {
                    Error::protocol("写存储：WRITE-FLASH 发送失败")
                } else {
                    e
                }
            })?;

        // ② 期望 CMD:DOWNLOAD-FILE，里面带 packet_length。
        let cmd_resp = self.session.read_response().map_err(|e| {
            if e.message.is_empty() {
                Error::timeout("写存储：未收到命令结果")
            } else {
                e
            }
        })?;
        let cmd = XmlSession::command_of(&cmd_resp);
        if !cmd.to_uppercase().contains("DOWNLOAD-FILE") {
            let detail = XmlSession::result_ok(&cmd_resp)
                .err()
                .map(|e| e.message)
                .unwrap_or_else(|| cmd_resp.chars().take(120).collect());
            return Err(Error::protocol(format!(
                "写存储：DA 未进入数据传输（命令={}，结果={}）",
                if cmd.is_empty() { "?" } else { &cmd },
                detail
            )));
        }
        // packet_length 由 DA 给；拿不到就用通道包长（保守）。
        let packet_len = parse_int_base0(XmlSession::field_value(&cmd_resp, "packet_length").trim())
            .filter(|v| *v > 0)
            .unwrap_or(0x400);

        // ③ 宣告总长。
        self.session.ack_value(length)?;
        let ready = self.session.read_response().map_err(|e| {
            if e.message.is_empty() {
                Error::timeout("写存储：等待 DA 就绪失败")
            } else {
                e
            }
        })?;
        if !is_ok_response(&ready) {
            return Err(Error::protocol(format!(
                "写存储：DA 未就绪（{}）",
                ready.chars().take(80).collect::<String>()
            )));
        }

        // ④ 逐块发。每块之前先 `OK@0x0` 表示"我要发下一块了"。
        //    分块同时受 DA 报的 packet_length 和**通道单包上限**约束。
        let channel_cap = self.session.max_write_packet(); // 0 = 不限
        let mut sent: u64 = 0;
        while sent < length {
            self.session.ack_value(0)?;
            let go_resp = self.session.read_response().map_err(|e| {
                if e.message.is_empty() {
                    Error::timeout("写存储：等待发块许可失败")
                } else {
                    e
                }
            })?;
            if !is_ok_response(&go_resp) {
                return Err(Error::protocol(format!(
                    "写存储：DA 未允许发块（{}）",
                    go_resp.chars().take(80).collect::<String>()
                )));
            }

            let mut want64 = packet_len.min(length - sent);
            if channel_cap > 0 {
                want64 = want64.min(channel_cap as u64);
            }
            let want = want64 as usize;
            let mut chunk = vec![0u8; want];
            let mut read_total = 0usize;
            while read_total < want {
                let n = source.read(&mut chunk[read_total..]).map_err(|e| {
                    Error::io(format!("写存储：数据源读取失败（已发 {sent} / {length}）：{e}"))
                })?;
                if n == 0 {
                    return Err(Error::io(format!(
                        "写存储：数据源提前结束（已发 {sent} / {length}）"
                    )));
                }
                read_total += n;
            }
            self.session.send_data_packet(&chunk)?;

            let ack_resp = self.session.read_response().map_err(|e| {
                if e.message.is_empty() {
                    Error::timeout("写存储：等待块确认失败")
                } else {
                    e
                }
            })?;
            if !is_ok_response(&ack_resp) {
                return Err(Error::protocol(format!(
                    "写存储：DA 未确认数据块（{}）",
                    ack_resp.chars().take(80).collect::<String>()
                )));
            }
            sent += want as u64;
        }

        // ⑤ 收尾：读 CMD:END → 再读 CMD:START。
        let end_resp = self.session.read_response().map_err(|e| {
            if e.message.is_empty() {
                Error::timeout("写存储：未收到结束命令")
            } else {
                e
            }
        })?;
        let end_cmd = XmlSession::command_of(&end_resp);
        if !end_cmd.is_empty() && !end_cmd.to_uppercase().contains("END") {
            return Err(Error::protocol(format!("写存储：结束命令异常（{end_cmd}）")));
        }
        // 与 upload_mem_image 同一套收尾：ACK 结束帧 → 读 CMD:START → ACK 之。
        self.session.ack()?;
        if let Ok(start_resp) = self.session.read_response() {
            let start_cmd = XmlSession::command_of(&start_resp);
            if !start_cmd.is_empty() && !start_cmd.to_uppercase().contains("START") {
                self.session.emit_log(
                    "warning",
                    format!("写存储：复位命令为 {start_cmd}（期望 CMD:START）"),
                );
            }
            self.session.ack()?;
        } else {
            self.session.emit_log("warning", "写存储：未等到复位帧（CMD:START）");
        }
        self.session.emit_log(
            "info",
            format!("写存储完成：{storage} @0x{offset:x}，{sent} 字节"),
        );
        Ok(sent)
    }

    /// 按 (存储类型, LUN) 拼出 DA 存储名。LUN 越界返回 None。
    ///   eMMC: LUN0 → "EMMC-USER"；LUN1 → "EMMC-BOOT1"；LUN2 → "EMMC-BOOT2"
    ///   UFS : "UFS-LU<lun>"
    pub fn storage_name_for_lun(r#type: StorageType, lun: u32) -> Option<String> {
        match r#type {
            StorageType::Emmc => match lun {
                0 => Some("EMMC-USER".to_string()),
                1 => Some("EMMC-BOOT1".to_string()),
                2 => Some("EMMC-BOOT2".to_string()),
                _ => None,
            },
            StorageType::Ufs => {
                // UFS 的逻辑单元直接用 LU 编号，常见的 0..7。
                if lun > 7 {
                    None
                } else {
                    Some(format!("UFS-LU{lun}"))
                }
            }
            _ => None,
        }
    }

    // ── MEM:// 上传（stage-2 BOOT-TO / SLA 签名共用骨架）──────────────────────

    /// 公共「MEM:// 上传」骨架：发命令 → 等 DOWNLOAD-FILE → ACK → OK@0x<len> →
    /// 逐块上传（OK@0x0 许可 / OK 数据块确认）→ 读 CMD:END → ACK → 读 CMD:START → ACK。
    /// 分块受 packet_length 与通道单包上限（max_write_packet）双重约束。
    /// BOOT-TO（stage-2 引导）与 SECURITY-SET-FLASH-POLICY（SLA 签名）共用。
    fn upload_mem_image(&mut self, xml: &str, what: &str, blob: &[u8]) -> Result<()> {
        let resp = self.session.send_command(xml).map_err(|e| {
            if e.message.is_empty() {
                Error::protocol(format!("{what}：命令发送失败"))
            } else {
                e
            }
        })?;
        if resp.trim().len() >= 4 && resp.trim().as_bytes()[..4].eq_ignore_ascii_case(b"ERR!") {
            let reason = resp.trim()[4..].trim().to_string();
            return Err(Error::protocol(format!(
                "{what}：DA 报错：{}",
                if reason.is_empty() { "ERR!（未给原因）".to_string() } else { reason }
            )));
        }

        // ① 命令结果帧：期望 CMD:DOWNLOAD-FILE（带 packet_length）。
        //    容忍 DA 跳过裸 OK 帧直接给 DOWNLOAD-FILE（帧已消费）。
        let cmd_resp = if XmlSession::command_of(&resp).to_uppercase().contains("DOWNLOAD-FILE") {
            resp
        } else {
            self.session.read_response().map_err(|e| {
                if e.message.is_empty() {
                    Error::timeout(format!("{what}：未等到 DOWNLOAD-FILE 宣告"))
                } else {
                    e
                }
            })?
        };
        let cmd = XmlSession::command_of(&cmd_resp);
        if !cmd.to_uppercase().contains("DOWNLOAD-FILE") {
            // DA 拒了这次上传（典型：签名/SLA 校验没过）——把 DA 原文带出去。
            let detail = XmlSession::result_ok(&cmd_resp)
                .err()
                .map(|e| e.message)
                .unwrap_or_else(|| cmd_resp.chars().take(160).collect());
            return Err(Error::protocol(format!(
                "{what}：DA 未进入数据传输（命令={}，结果={}）",
                if cmd.is_empty() { "?" } else { &cmd },
                detail
            )));
        }
        // 协议：主机 ACK DOWNLOAD-FILE 宣告。
        self.session.ack()?;

        // packet_length：DA 给的分块大小；拿不到用默认包长兜底。
        let mut packet_len = parse_int_base0(
            XmlSession::field_value(&cmd_resp, "packet_length").trim(),
        )
        .filter(|v| *v > 0)
        .unwrap_or(0x1000);
        packet_len = packet_len.clamp(0x200, 0x4000);

        // ② 宣告总长 → DA 回 OK。
        self.session.ack_value(blob.len() as u64)?;
        let ready = self.session.read_response().map_err(|e| {
            if e.message.is_empty() {
                Error::timeout(format!("{what}：未等到长度确认"))
            } else {
                e
            }
        })?;
        if !is_ok_response(&ready) {
            return Err(Error::protocol(format!(
                "{what}：DA 未确认总长（{}）",
                ready.chars().take(80).collect::<String>()
            )));
        }

        // ③ 逐块上传。每块之前主机发 OK@0x0 表示"我要发下一块了"。
        //    分块同时受 packet_length 与通道单包上限约束（LibUsb 直连的 bulk
        //    端点可能 < 0x1000；超了 send_data_packet 直接拒收）。
        let channel_cap = self.session.max_write_packet(); // 0 = 不限
        let mut sent: u64 = 0;
        let mut chunk_size = packet_len.min(0x4000);
        if channel_cap > 0 {
            chunk_size = chunk_size.min(channel_cap as u64);
        }
        while sent < blob.len() as u64 {
            self.session.ack_value(0)?;
            let go_resp = self.session.read_response().map_err(|e| {
                if e.message.is_empty() {
                    Error::timeout(format!("{what}：未等到发块许可"))
                } else {
                    e
                }
            })?;
            if !is_ok_response(&go_resp) {
                return Err(Error::protocol(format!(
                    "{what}：DA 未允许发块（{}）",
                    go_resp.chars().take(80).collect::<String>()
                )));
            }
            let want = chunk_size.min(blob.len() as u64 - sent) as usize;
            self.session.send_data_packet(&blob[sent as usize..sent as usize + want])?;
            let ack_resp = self.session.read_response().map_err(|e| {
                if e.message.is_empty() {
                    Error::timeout(format!("{what}：未等到块确认"))
                } else {
                    e
                }
            })?;
            if !is_ok_response(&ack_resp) {
                return Err(Error::protocol(format!(
                    "{what}：DA 未确认数据块（{}）",
                    ack_resp.chars().take(80).collect::<String>()
                )));
            }
            sent += want as u64;
        }

        // ④ 收尾：读 CMD:END → ACK → 读 CMD:START → ACK。
        let end_resp = self.session.read_response().map_err(|e| {
            if e.message.is_empty() {
                Error::timeout(format!("{what}：CMD:END 结束帧未收到 —— 无法确认 DA 已收完数据"))
            } else {
                e
            }
        })?;
        if let Some(at) = find_ascii_ci(&end_resp, "ERR!") {
            let reason: String = end_resp[at + 4..].trim().chars().take(120).collect();
            return Err(Error::protocol(format!("{what}：DA 报错：{reason}")));
        }
        self.session.ack()?;
        if let Ok(start_resp) = self.session.read_response() {
            let upper = start_resp.to_uppercase();
            if !upper.contains("CMD:START") && !upper.contains("START") {
                self.session.emit_log(
                    "warning",
                    format!("{what}：复位帧不是 CMD:START（{}）", start_resp.chars().take(80).collect::<String>()),
                );
            }
            self.session.ack()?;
        } else {
            self.session.emit_log("warning", format!("{what}：未等到复位帧（CMD:START）"));
        }
        Ok(())
    }
}

/// DA 的「OK」应答判定：必须是整词 `OK` / `OK@<值>` 或带 `<result>OK</result>` 的 XML。
///
/// 不能按 `contains("OK")` 判：`BROKEN` / `TOKEN` / `NOT OK` 都含 `OK`，
/// 会把错误应答误当成功。
fn is_ok_response(resp: &str) -> bool {
    let text = resp.trim();
    if text.is_empty() {
        return false;
    }
    let upper = text.to_ascii_uppercase();
    if upper == "OK" || upper.starts_with("OK@") || upper.starts_with("OK ") {
        return true;
    }
    if upper.starts_with("OK\r") || upper.starts_with("OK\n") || upper.starts_with("OK<") {
        return true;
    }
    XmlSession::result_ok(text).is_ok()
}

/// 大小写不敏感查找 ASCII needle 在 haystack 中的字节下标。
fn find_ascii_ci(haystack: &str, needle: &str) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    let hay = haystack.as_bytes();
    let needle_bytes = needle.as_bytes();
    (0..=hay.len() - needle_bytes.len()).find(|&i| {
        hay[i..i + needle_bytes.len()]
            .iter()
            .zip(needle_bytes)
            .all(|(a, b)| a.eq_ignore_ascii_case(b))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::{MockTransport, shared_transport};
    use crate::xml_session::{XML_DATA_TYPE_FLOW, XML_PACKET_MAGIC, XML_PACKET_HEADER_LEN};
    use kun_core::ErrorKind;

    fn framed(datatype: u32, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(XML_PACKET_HEADER_LEN + payload.len());
        out.extend_from_slice(&XML_PACKET_MAGIC.to_le_bytes());
        out.extend_from_slice(&datatype.to_le_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn build_command_template() {
        let xml = XmlDa::build_command("END", &[], "1.0");
        assert_eq!(
            xml,
            "<?xml version=\"1.0\" encoding=\"utf-8\"?><da><version>1.0</version><command>CMD:END</command></da>"
        );
        let fields = [XmlDa::field("partition", "EMMC_USER")];
        let xml = XmlDa::build_command("READ-FLASH", &fields, "1.0");
        assert!(xml.contains("<arg><partition>EMMC_USER</partition></arg>"));
    }

    #[test]
    fn field_escapes_user_input() {
        let f = XmlDa::field("partition", "a&b<c>\"q\"");
        assert_eq!(f, "<partition>a&amp;b&lt;c&gt;&quot;q&quot;</partition>");
    }

    #[test]
    fn mem_target_format() {
        assert_eq!(XmlDa::mem_target(0x1000, 0x2000), "MEM://0x1000:0x2000");
    }

    #[test]
    fn storage_name_for_lun_table() {
        assert_eq!(XmlDa::storage_name_for_lun(StorageType::Emmc, 0).as_deref(), Some("EMMC-USER"));
        assert_eq!(XmlDa::storage_name_for_lun(StorageType::Emmc, 1).as_deref(), Some("EMMC-BOOT1"));
        assert_eq!(XmlDa::storage_name_for_lun(StorageType::Emmc, 2).as_deref(), Some("EMMC-BOOT2"));
        assert_eq!(XmlDa::storage_name_for_lun(StorageType::Emmc, 3), None);
        assert_eq!(XmlDa::storage_name_for_lun(StorageType::Ufs, 3).as_deref(), Some("UFS-LU3"));
        assert_eq!(XmlDa::storage_name_for_lun(StorageType::Ufs, 8), None);
        assert_eq!(XmlDa::storage_name_for_lun(StorageType::Nand, 0), None);
    }

    #[test]
    fn read_partition_table_parses_pt_items() {
        // 脚本：发命令 → DA 回完整 XML 应答（带 <pt> 表 + <result>OK</result>）
        let table_xml = "<host><version>1.0</version><command>CMD:READ-PARTITION-TABLE</command><arg><partition_table><pt><name>boot</name><start>0x100000</start><size>0x200000</size></pt><pt><name>system</name><start>033554432</start><size>0x4000000</size></pt></partition_table></arg><result>OK</result></host>";
        let mut mock = MockTransport::new();
        mock.push_rx(&framed(XML_DATA_TYPE_FLOW, format!("{table_xml}\0").as_bytes()));
        let shared = shared_transport(mock);
        let mut session = XmlSession::new(shared);
        let entries = {
            let mut da = XmlDa::new(&mut session);
            da.read_partition_table().unwrap()
        };
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].name, "boot");
        assert_eq!(entries[0].start, 0x100000);
        assert_eq!(entries[0].size, 0x200000);
        assert_eq!(entries[1].name, "system");
        // `toULongLong(x, 0)` 口径：033… 前导 0 → 八进制
        assert_eq!(entries[1].start, parse_int_base0("033554432").unwrap());
        assert_eq!(entries[1].size, 0x4000000);
    }

    #[test]
    fn read_partition_table_err_response_fails() {
        let mut mock = MockTransport::new();
        mock.push_rx(&framed(XML_DATA_TYPE_FLOW, b"ERR!too bad\0"));
        let shared = shared_transport(mock);
        let mut session = XmlSession::new(shared);
        let mut da = XmlDa::new(&mut session);
        let err = da.read_partition_table().unwrap_err();
        assert_eq!(err.kind, ErrorKind::Protocol);
        assert!(err.message.contains("too bad"));
    }

    #[test]
    fn xml_escape_roundtrip_in_command() {
        // 用户分区名带 & < 时，整条命令必须仍是合法单行 XML（不产生嵌套标签）
        let fields = [XmlDa::field("partition", "a<b")];
        let xml = XmlDa::build_command("WRITE-FLASH", &fields, "1.0");
        assert!(xml.contains("<partition>a&lt;b</partition>"));
        assert!(!xml.matches("<partition>").nth(1).is_some());
    }

    #[test]
    fn xml_host_capability_string_stable() {
        assert_eq!(
            XmlDa::xml_host_capability(),
            "CMD:DOWNLOAD-FILE^1@CMD:FILE-SYS-OPERATION^1@CMD:PROGRESS-REPORT^1@CMD:UPLOAD-FILE^1@"
        );
    }

    #[test]
    fn find_open_tag_whole_word() {
        let text = "<ptx>nope</ptx><pt><name>x</name></pt>";
        let at = find_open_tag(text, "pt", 0).unwrap();
        assert_eq!(&text[at..at + 3], "<pt");
        assert_eq!(find_open_tag(text, "missing", 0), None);
    }
}
