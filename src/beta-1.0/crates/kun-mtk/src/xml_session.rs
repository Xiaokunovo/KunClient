//! `xml_session` — MTK DA 的 **XML 命令**会话（MTK_DA_v6 体系）。
//!
//! 对应 C++ 的 `MtkXmlSession.h/.cpp`。
//!
//! 🔴 线格式：**不是纯文本流**，与 XFlash 共用同一套包头：
//!
//!   ┌────────── 12 字节包头 ──────────┐┌───── payload ─────┐
//!   │ magic 0xFEEEEEEF │ type │ length ││ length 个字节     │
//!   └────────── <III 小端 ───────────┘└──────────────────┘
//!
//!   type（datatype）两种：
//!     · ProtocolFlow(1) = 应答；
//!     · Message(2)      = DA 日志，多 4 字节优先级，**必须整段消费后跳过**，
//!                         否则下一帧会从日志中间开始，全线错位。
//!
//!   XML DA 的 payload 是 `<da><version>1.0</version><command>CMD:XXX</command>…</da>`
//!   文本并以 NUL 结尾。
//!
//! ✅ 帧收发（含 Message 包跳过）、字段提取、结果判定。
//! ✅ 高层命令见 [`crate::xml_da`]（由本类拼装具体 XML）。

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use kun_core::{Error, Result};

use crate::transport::{SharedTransport, lock_transport};
use crate::types::LogFn;

/// 单帧超时（毫秒）。与 XFlash 的 kFrameTimeoutMs 同口径。
pub const XML_FRAME_TIMEOUT_MS: u64 = 5000;

/// 单帧 payload 上限。分区表应答可能上百 KB，给 8 MiB 足够且能挡住坏长度。
pub const XML_MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;

/// 12 字节包头：magic / datatype / length，全部小端。
pub const XML_PACKET_HEADER_LEN: usize = 12;
pub const XML_PACKET_MAGIC: u32 = 0xFEEEEEEF;

/// datatype 取值（与 XFlash 的同名常量语义一致）。
pub const XML_DATA_TYPE_FLOW: u32 = 1; ///< ProtocolFlow：命令/应答
pub const XML_DATA_TYPE_MESSAGE: u32 = 2; ///< Message：DA 日志（多 4 字节优先级）

/// 文本 payload 的结尾符。XML DA 的 payload 以 NUL 收尾。
pub const XML_TERMINATOR: u8 = 0;

/// `<field` 之后的第一个字符必须是这些之一，这个标签才算"名字就是 field"。
/// 否则 `<size_x>` 会被误认成 `<size>`。
fn is_tag_name_end(ch: u8) -> bool {
    matches!(ch, b'>' | b'/' | b' ' | b'\t' | b'\r' | b'\n')
}

/// 把可能很长的应答截断成一行，供错误文案使用（日志里塞整帧会把 UI 刷爆）。
fn brief(text: &str, max_chars: usize) -> String {
    let one_line: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() <= max_chars {
        return one_line;
    }
    let truncated: String = one_line.chars().take(max_chars).collect();
    format!("{truncated}…")
}

/// 大小写不敏感地找 needle；下标为原串字节下标（needle 必须为纯 ASCII）。
fn find_ci(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() || from >= haystack.len() {
        return None;
    }
    let needle_lower: Vec<u8> = needle.iter().map(|b| b.to_ascii_lowercase()).collect();
    (from..=haystack.len() - needle.len()).find(|&i| {
        haystack[i..i + needle.len()]
            .iter()
            .zip(&needle_lower)
            .all(|(a, b)| a.to_ascii_lowercase() == *b)
    })
}

/// 从裸键值文本（`…result=OK…`）里取值。
///   键名必须**整词**匹配（`myresult=` 不算命中）；
///   值取到空白 / `<` / `;` / `,` 为止（这些是公开文本应答里仅有的分隔符）。
/// 🔴 只支持 `key=value`；`key="value"` / `key:value` 未获资料确认，不认。
fn plain_key_value(text: &str, key: &str) -> Option<String> {
    let want = format!("{key}=");
    let bytes = text.as_bytes();
    let mut from = 0usize;
    loop {
        let at = find_ci(bytes, want.as_bytes(), from)?;
        // 整词边界：键名前一个字符不能是字母数字或 '_'
        let boundary = at == 0
            || !(bytes[at - 1].is_ascii_alphanumeric() || bytes[at - 1] == b'_');
        if !boundary {
            from = at + 1;
            continue;
        }
        let value_start = at + want.len();
        let mut end = value_start;
        while end < bytes.len() {
            let ch = bytes[end];
            if ch.is_ascii_whitespace() || ch == b'<' || ch == b';' || ch == b',' {
                break;
            }
            end += 1;
        }
        return Some(text[value_start..end].trim().to_string());
    }
}

/// XML DA 命令/应答会话。**不因共享通道而持有所有权**：DA 通道归 BromSession，
/// 换口由 device_session 负责 —— 与 XflashSession 同一规则。
pub struct XmlSession {
    tp: SharedTransport,
    cancel: Option<Arc<AtomicBool>>,
    log_fn: Option<LogFn>,
    timeout_ms: u64,
    usable: bool,
}

impl XmlSession {
    pub fn new(transport: SharedTransport) -> Self {
        Self { tp: transport, cancel: None, log_fn: None, timeout_ms: XML_FRAME_TIMEOUT_MS, usable: true }
    }

    pub fn set_cancel_fn(&mut self, cancel: Arc<AtomicBool>) {
        self.cancel = Some(cancel);
    }

    pub fn set_log_fn(&mut self, log: LogFn) {
        self.log_fn = Some(log);
    }

    /// 单帧超时（毫秒）。默认 XML_FRAME_TIMEOUT_MS；单测用它把"设备沉默"的用例压到毫秒级。
    pub fn set_timeout_ms(&mut self, ms: u64) {
        self.timeout_ms = if ms > 0 { ms } else { XML_FRAME_TIMEOUT_MS };
    }

    pub fn timeout_ms(&self) -> u64 {
        self.timeout_ms
    }

    /// 通道单包上限（0 = 未知/不限）。XmlDa 分块必须按它切。
    pub fn max_write_packet(&self) -> usize {
        lock_transport(&self.tp).max_write_packet()
    }

    /// 供 device_session 换口后重建 DA 会话（与 BromSession::transport 同口径）。
    pub fn transport(&self) -> SharedTransport {
        Arc::clone(&self.tp)
    }

    /// 帧边界是否仍然可信。为 false 后 send_command 一律直接失败 —— 与
    /// XflashSession::is_usable 同一套纪律：帧边界一旦坏了，继续发命令只会把错误
    /// 叠加成"设备不说话"。
    /// 🔴 见 read_frame 的判定口径：**吃进过半帧**（或写失败）才置 false；
    ///    一个字节都没收到的纯超时**不**置 false —— 流里没留下任何残帧。
    pub fn is_usable(&self) -> bool {
        self.usable
    }

    fn cancelled(&self) -> bool {
        self.cancel.as_ref().is_some_and(|c| c.load(Ordering::Acquire))
    }

    /// 供高层（XmlDa）透传日志：与本会话的日志回调同一通道。
    pub(crate) fn emit_log(&self, level: &str, message: impl AsRef<str>) {
        self.log(level, message);
    }

    fn log(&self, level: &str, message: impl AsRef<str>) {
        if let Some(log) = &self.log_fn {
            log(level, message.as_ref());
        }
    }

    // ── 帧原语 ──────────────────────────────────────────────────────────────

    /// 读一帧：12 字节包头 + payload。跳过 Message 日志包。
    /// @param raw_data  true = 当数据帧处理（不削 NUL、不跳过 Message）。
    fn read_frame(&mut self, raw_data: bool) -> Result<Vec<u8>> {
        // 最多跳过这么多个 Message 包：DA 吐日志可以很长，但必须有上限，
        // 否则一个疯狂打日志的 DA 能让这里永远转下去。
        const MAX_SKIPPED_MESSAGES: usize = 256;

        for _ in 0..=MAX_SKIPPED_MESSAGES {
            if self.cancelled() {
                return Err(Error::cancelled());
            }

            // ① 12 字节包头。整帧计时从这里开始。
            let header = {
                let mut tp = lock_transport(&self.tp);
                tp.read_exact(XML_PACKET_HEADER_LEN, self.timeout_ms)?
            };
            if header.len() != XML_PACKET_HEADER_LEN {
                // 收到 1..11 字节 = 半帧头已被消费，流已错位；与正文半帧同一纪律：
                // 必须毒化会话，绝不能继续在错位的流上发命令。一个字节都没收到才是纯超时。
                if !header.is_empty() {
                    self.usable = false;
                }
                return Err(Error::timeout(format!(
                    "等待应答包头超时（{} ms，收到 {}/{} 字节）",
                    self.timeout_ms,
                    header.len(),
                    XML_PACKET_HEADER_LEN
                )));
            }

            let magic = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
            if magic != XML_PACKET_MAGIC {
                // 包头都不对 = 帧边界已经不可信。这是**不可恢复**的错位。
                self.usable = false;
                return Err(Error::protocol(format!(
                    "应答包头 magic 不对（0x{magic:08X}，期望 0x{XML_PACKET_MAGIC:08X}）—— 帧边界已失步"
                )));
            }

            let datatype = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
            let length = u32::from_le_bytes([header[8], header[9], header[10], header[11]]);

            // ② Message 包（DA 日志）：多 4 字节优先级，吃掉后继续等下一条。
            if datatype == XML_DATA_TYPE_MESSAGE {
                if length < 4 {
                    self.usable = false;
                    return Err(Error::protocol(format!("DA 日志包长度异常（{length}）")));
                }
                let text_len = (length - 4) as usize;
                if text_len > XML_MAX_FRAME_BYTES {
                    self.usable = false;
                    return Err(Error::protocol(format!("DA 日志包过长（{text_len} 字节）")));
                }
                // 优先级 4 字节 + 正文，一起读掉（必须整段消费，否则下一帧从中间开始）。
                let msg = {
                    let mut tp = lock_transport(&self.tp);
                    tp.read_exact(length as usize, self.timeout_ms)?
                };
                if msg.len() != length as usize {
                    self.usable = false;
                    return Err(Error::protocol("DA 日志包读取不完整"));
                }
                // 日志正文从第 4 字节起；去掉结尾 NUL 后作为 info 行吐出去。
                let mut text = &msg[4..];
                while text.last() == Some(&0) {
                    text = &text[..text.len() - 1];
                }
                if !text.is_empty() {
                    self.log("info", format!("[DA] {}", String::from_utf8_lossy(text).trim()));
                }
                continue; // 继续等下一条真正的应答
            }

            // ③ ProtocolFlow：这就是应答。
            if length as usize > XML_MAX_FRAME_BYTES {
                self.usable = false;
                return Err(Error::protocol(format!(
                    "应答包过长（{length} 字节，上限 {XML_MAX_FRAME_BYTES}）"
                )));
            }
            let mut payload = Vec::new();
            if length > 0 {
                payload = {
                    let mut tp = lock_transport(&self.tp);
                    tp.read_exact(length as usize, self.timeout_ms)?
                };
                if payload.len() != length as usize {
                    // 吃了一半 —— 帧边界不可信，必须废会话。
                    self.usable = false;
                    return Err(Error::protocol(format!(
                        "应答正文读取不完整（{}/{} 字节）",
                        payload.len(),
                        length
                    )));
                }
            }
            // 文本协议的 payload 以 NUL 结尾，去掉。
            // 🔴 数据帧例外：二进制内容里的 0x00 是有效字节，削掉就是数据损坏。
            if !raw_data {
                while payload.last() == Some(&0) {
                    payload.pop();
                }
            }
            return Ok(payload);
        }

        Err(Error::timeout(format!("连续跳过 {MAX_SKIPPED_MESSAGES} 个 DA 日志包仍未收到应答")))
    }

    /// 发一条命令并读回一帧应答。
    /// @param cmd 命令体（**不含**结尾 NUL；带了也容忍，本函数会先削掉）
    /// @return 应答文本（已去掉结尾 NUL）
    pub fn send_command(&mut self, cmd: &str) -> Result<String> {
        if !self.usable {
            return Err(Error::protocol(
                "文本 DA 会话已失效（帧边界不再可信），必须重新连接后再发命令",
            ));
        }
        {
            let tp = lock_transport(&self.tp);
            if !tp.is_open() {
                return Err(Error::transport("文本 DA 通道未打开"));
            }
        }
        if self.cancelled() {
            return Err(Error::cancelled());
        }

        // 调用方多给了一个结尾 NUL 也不计较，先削掉再判空。
        let mut body = cmd.as_bytes().to_vec();
        while body.last() == Some(&XML_TERMINATOR) {
            body.pop();
        }
        if String::from_utf8_lossy(&body).trim().is_empty() {
            return Err(Error::invalid_input("命令体为空"));
        }
        // 命令体里再带 NUL 会把帧从中间截断（设备侧只看到前半段）。必须是错误，
        // 不能悄悄发出去。
        if body.contains(&XML_TERMINATOR) {
            return Err(Error::invalid_input("命令体含 NUL，会把帧从中间截断"));
        }
        // 文本 payload 以 NUL 结尾（长度含这个 NUL）。
        body.push(XML_TERMINATOR);

        let mut header = [0u8; XML_PACKET_HEADER_LEN];
        header[..4].copy_from_slice(&XML_PACKET_MAGIC.to_le_bytes());
        header[4..8].copy_from_slice(&XML_DATA_TYPE_FLOW.to_le_bytes());
        header[8..12].copy_from_slice(&(body.len() as u32).to_le_bytes());

        // 发之前丢掉已知残留：上一次超时留下的半帧不能被当成本帧应答。
        {
            let mut tp = lock_transport(&self.tp);
            tp.clear();
        }

        {
            let mut tp = lock_transport(&self.tp);
            if let Err(e) = tp.write_all(&header).and_then(|()| tp.write_all(&body)) {
                self.usable = false;
                self.log("error", format!("文本命令「{}」发送失败", brief(cmd, 96)));
                return Err(Error::transport(format!("发送命令失败：{e}")));
            }
        }

        let raw = self.read_frame(false)?;
        if raw.is_empty() {
            // 收全了但内容为空（payload 只有一个 NUL）。传输层仍算"收到一帧"，
            // 由 result_ok() 判失败 —— 传输层不该替调用方解释语义。
            self.log("warning", format!("文本命令「{}」收到空应答帧", brief(cmd, 96)));
        }
        Ok(String::from_utf8_lossy(&raw).into_owned())
    }

    /// 发一个裸文本帧（不加 XML 外壳）。用于 `OK` / `OK@0x…` 这类握手应答。
    /// 数据帧层必须用它 —— 那些应答本身就是协议词汇，不是 XML 命令。
    pub fn send_text(&mut self, text: &str) -> Result<()> {
        if !self.usable {
            return Err(Error::protocol("XML DA 会话已失效，必须重新连接"));
        }
        {
            let tp = lock_transport(&self.tp);
            if !tp.is_open() {
                return Err(Error::transport("XML DA 通道未打开"));
            }
        }
        if self.cancelled() {
            return Err(Error::cancelled());
        }

        let mut body = text.as_bytes().to_vec();
        while body.last() == Some(&XML_TERMINATOR) {
            body.pop();
        }
        if body.contains(&XML_TERMINATOR) {
            return Err(Error::invalid_input("裸帧内容含 NUL"));
        }
        body.push(XML_TERMINATOR);

        let mut header = [0u8; XML_PACKET_HEADER_LEN];
        header[..4].copy_from_slice(&XML_PACKET_MAGIC.to_le_bytes());
        header[4..8].copy_from_slice(&XML_DATA_TYPE_FLOW.to_le_bytes());
        header[8..12].copy_from_slice(&(body.len() as u32).to_le_bytes());

        let mut tp = lock_transport(&self.tp);
        if let Err(e) = tp.write_all(&header).and_then(|()| tp.write_all(&body)) {
            // 写失败 = 可能只发了一半 → 帧边界不再可信。
            self.usable = false;
            return Err(Error::transport(format!("发送握手帧失败：{e}")));
        }
        Ok(())
    }

    /// 发 `OK`（裸帧）。
    pub fn ack(&mut self) -> Result<()> {
        self.send_text("OK")
    }

    /// 发 `OK@0x<hex>`（裸帧），用于宣告本次数据传输的总长度。
    pub fn ack_value(&mut self, value: u64) -> Result<()> {
        self.send_text(&format!("OK@0x{value:x}"))
    }

    /// 读一个**数据包**（12 字节包头 + 原始 payload），**不做任何文本处理**
    /// —— 二进制数据里的 0x00 是有效内容，绝不能像文本帧那样削尾。
    pub fn read_data_packet(&mut self) -> Result<Vec<u8>> {
        self.read_frame(true)
    }

    /// 发一个数据包（12 字节包头 + 原始 payload）。
    /// 🔴 单包不能超过 max_write_packet()，调用方负责分块 —— 本函数只做发送。
    pub fn send_data_packet(&mut self, payload: &[u8]) -> Result<()> {
        if !self.usable {
            return Err(Error::protocol("XML DA 会话已失效，必须重新连接"));
        }
        {
            let tp = lock_transport(&self.tp);
            if !tp.is_open() {
                return Err(Error::transport("XML DA 通道未打开"));
            }
        }
        let cap = lock_transport(&self.tp).max_write_packet();
        if cap > 0 && payload.len() > cap {
            // 超包长会让 DA 侧拼帧错乱 —— 必须是调用方的错误，不能悄悄截断。
            return Err(Error::invalid_input(format!(
                "数据包 {} 字节超过通道上限 {}，调用方必须先分块",
                payload.len(),
                cap
            )));
        }

        let mut header = [0u8; XML_PACKET_HEADER_LEN];
        header[..4].copy_from_slice(&XML_PACKET_MAGIC.to_le_bytes());
        header[4..8].copy_from_slice(&XML_DATA_TYPE_FLOW.to_le_bytes());
        header[8..12].copy_from_slice(&(payload.len() as u32).to_le_bytes());

        let mut tp = lock_transport(&self.tp);
        if let Err(e) = tp.write_all(&header).and_then(|()| tp.write_all(payload)) {
            self.usable = false;
            return Err(Error::transport(format!("发送数据包失败：{e}")));
        }
        Ok(())
    }

    /// 从应答里取 `<command>` 的值（如 `CMD:START` / `CMD:UPLOAD-FILE`）。
    /// 与 field_value 不同：它只认**第一个** command 元素，因为一条应答里
    /// 同时可能出现"当前命令"和"下一阶段命令"。
    pub fn command_of(response: &str) -> String {
        Self::field_value(response, "command").trim().to_string()
    }

    /// 再读一帧应答（不发送任何东西）。
    /// 数据握手是多帧的：`OK` → `CMD:UPLOAD-FILE` → `OK@0x…` → `OK` …
    /// send_command 只读第一帧，后续帧靠本函数推进。
    pub fn read_response(&mut self) -> Result<String> {
        if !self.usable {
            return Err(Error::protocol("XML DA 会话已失效，必须重新连接"));
        }
        {
            let tp = lock_transport(&self.tp);
            if !tp.is_open() {
                return Err(Error::transport("XML DA 通道未打开"));
            }
        }
        let raw = self.read_frame(false)?;
        Ok(String::from_utf8_lossy(&raw).into_owned())
    }

    // ── 应答解析 ────────────────────────────────────────────────────────────

    /// 从应答里取 `<field>值</field>` 的文本（已 trim）。
    ///   字段名整词匹配（取 `size` 不会命中 `<size_x>`）、大小写不敏感；
    ///   带属性的元素（`<size unit="KB">1024</size>`）也能取；
    ///   没有该字段 / 元素未闭合 / 自闭合 → 返回 None（**不瞎猜**）。
    pub fn field_value(response: &str, field: &str) -> String {
        let name = field.trim();
        if response.is_empty() || name.is_empty() {
            return String::new();
        }
        // 名字里带尖括号/斜杠只可能来自调用方拼错，直接当"找不到"。
        if name.contains('<') || name.contains('>') || name.contains('/') {
            return String::new();
        }

        let bytes = response.as_bytes();
        let open_tag = format!("<{name}");
        let close_tag = format!("</{name}");

        let mut from = 0usize;
        loop {
            // 大小写不敏感地找开标签，但**下标始终是原串字节下标**
            // （先 to_lowercase 再找不可靠：to_lowercase 不保证长度不变）。
            let Some(open) = find_ci(bytes, open_tag.as_bytes(), from) else {
                return String::new();
            };

            let after_name = open + open_tag.len();
            if after_name >= bytes.len() || !is_tag_name_end(bytes[after_name]) {
                from = open + 1; // `<size_x>` 之类的近似标签，继续往后找
                continue;
            }

            // 跳过属性直到 '>'；途中遇到 "/>" 说明是空元素，没有取值。
            let mut pos = after_name;
            let mut tag_closed = false;
            while pos < bytes.len() {
                let ch = bytes[pos];
                if ch == b'/' && pos + 1 < bytes.len() && bytes[pos + 1] == b'>' {
                    return String::new(); // <field/>：自闭合，没有内容
                }
                if ch == b'>' {
                    pos += 1;
                    tag_closed = true;
                    break;
                }
                pos += 1;
            }
            if !tag_closed {
                return String::new(); // 标签都没闭合，这帧不完整
            }

            // 闭合标签同样要整词匹配（`</result_code>` 不是 `</result>`）。
            let mut close = pos;
            loop {
                let Some(c) = find_ci(bytes, close_tag.as_bytes(), close) else {
                    return String::new(); // 没有闭合标签 → 不瞎猜内容
                };
                let close_name_end = c + close_tag.len();
                if close_name_end < bytes.len() && is_tag_name_end(bytes[close_name_end]) {
                    return response[pos..c].trim().to_string();
                }
                close = close_name_end;
            }
        }
    }

    /// 判定应答结果：
    ///   · `result=OK`（或 `<result>OK</result>`）→ Ok(())；
    ///   · `result=ERR!xxx` / 应答以 `ERR!` 开头 → Err，message 写 DA 给的原因；
    ///   · 裸 `ACK` 应答 → Ok(())；
    ///   · 其它任何认不出来的应答 → Err（🔴 绝不把"读不懂"当成功）。
    /// TODO：`<response result="OK">` 这种**属性式**写法未获公开资料确认，
    ///       当前不认（会按上面最后一条返回 Err），需要真机抓包后再支持。
    pub fn result_ok(response: &str) -> Result<()> {
        let text = response.trim();
        if text.is_empty() {
            return Err(Error::protocol("应答为空"));
        }

        // ① 显式失败优先：ERR!<原因>
        if text.len() >= 4 && text.as_bytes()[..4].eq_ignore_ascii_case(b"ERR!") {
            let why = text[4..].trim();
            return Err(Error::protocol(if why.is_empty() {
                "DA 返回 ERR!（未给原因）".to_string()
            } else {
                why.to_string()
            }));
        }

        // ② result 字段：`<result>OK</result>` 与裸 `result=OK` 两种写法都认。
        let field = Self::field_value(text, "result");
        let value = if !field.is_empty() {
            field
        } else {
            plain_key_value(text, "result").unwrap_or_default()
        };
        if !value.is_empty() {
            if value.eq_ignore_ascii_case("OK") {
                return Ok(());
            }
            if value.len() >= 4 && value.as_bytes()[..4].eq_ignore_ascii_case(b"ERR!") {
                let why = value[4..].trim();
                return Err(Error::protocol(if why.is_empty() {
                    "DA 返回 result=ERR!（未给原因）".to_string()
                } else {
                    why.to_string()
                }));
            }
            // `result=` 出现了但值不是 OK：这是 DA 在说"不成功"，不能当成功。
            return Err(Error::protocol(format!("无法识别的 result 值：{value}")));
        }

        // ③ 裸 ACK。只认"整帧就是 ACK"：`ACK:xxx` / `ACK xxx` 这类带尾巴的写法未获
        //    公开资料确认，宁可判失败也不要把失败当成功。
        if text.eq_ignore_ascii_case("ACK") {
            return Ok(());
        }

        Err(Error::protocol(format!(
            "应答里既没有 ACK 也没有 result=OK，无法判定成功：{}",
            brief(text, 96)
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::{MockTransport, shared_transport};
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
    fn field_value_whole_word_match() {
        let resp = "<host><size>1024</size><size_x>99</size_x></host>";
        assert_eq!(XmlSession::field_value(resp, "size"), "1024");
        assert_eq!(XmlSession::field_value(resp, "size_x"), "99");
        // 带属性的元素也能取
        let with_attr = r#"<size unit="KB">2048</size>"#;
        assert_eq!(XmlSession::field_value(with_attr, "size"), "2048");
        // 自闭合 → 取不到
        assert_eq!(XmlSession::field_value("<size/>", "size"), "");
        // 未闭合 → 取不到（不瞎猜）
        assert_eq!(XmlSession::field_value("<size>1024", "size"), "");
        // 名字里带斜杠只可能是调用方拼错
        assert_eq!(XmlSession::field_value(resp, "size/"), "");
    }

    #[test]
    fn result_ok_variants() {
        assert!(XmlSession::result_ok("OK").is_err()); // 裸 OK 不是 ACK 也没有 result → 失败
        assert!(XmlSession::result_ok("ACK").is_ok());
        assert!(XmlSession::result_ok("result=OK").is_ok());
        assert!(XmlSession::result_ok("<result>OK</result>").is_ok());
        assert!(XmlSession::result_ok("result=ERR!boom").is_err());
        assert!(XmlSession::result_ok("ERR!flash locked").is_err());
        assert!(XmlSession::result_ok("<result>ERR!bad</result>").is_err());
        // 整词：myresult=OK 不算 result=OK
        assert!(XmlSession::result_ok("myresult=OK").is_err());
        // 垃圾应答：绝不当成功
        assert!(XmlSession::result_ok("???").is_err());
    }

    #[test]
    fn command_of_takes_first_command() {
        let resp = "<host><command>CMD:START</command><command>CMD:END</command></host>";
        assert_eq!(XmlSession::command_of(resp), "CMD:START");
    }

    #[test]
    fn send_command_writes_header_and_body() {
        let mut mock = MockTransport::new();
        let resp = framed(XML_DATA_TYPE_FLOW, b"<result>OK</result>\0");
        mock.push_rx(&resp);
        let handle = mock.clone();
        let shared = shared_transport(mock);
        let mut session = XmlSession::new(shared);
        let answer = session.send_command("<da><command>CMD:END</command></da>").unwrap();
        assert_eq!(answer, "<result>OK</result>"); // NUL 已削掉
        let written = handle.written();
        // 12 字节包头：magic / flow / length(=cmd+NUL)
        assert_eq!(&written[..4], &XML_PACKET_MAGIC.to_le_bytes());
        assert_eq!(&written[4..8], &XML_DATA_TYPE_FLOW.to_le_bytes());
        let body_len = u32::from_le_bytes([written[8], written[9], written[10], written[11]]) as usize;
        assert_eq!(body_len, "<da><command>CMD:END</command></da>".len() + 1);
        assert!(written[12..].ends_with(&[XML_TERMINATOR]));
    }

    #[test]
    fn send_command_rejects_nul_in_body() {
        let mut session = XmlSession::new(shared_transport(MockTransport::new()));
        let err = session.send_command("a\0b").unwrap_err();
        assert_eq!(err.kind, ErrorKind::InvalidInput);
    }

    #[test]
    fn message_packets_are_skipped() {
        let mut mock = MockTransport::new();
        // 先来一条 Message 日志（优先级 1 + "hello\0"），再来真正的 ProtocolFlow 应答
        let mut msg_payload = 1u32.to_le_bytes().to_vec();
        msg_payload.extend_from_slice(b"hello\0");
        mock.push_rx(&framed(XML_DATA_TYPE_MESSAGE, &msg_payload));
        mock.push_rx(&framed(XML_DATA_TYPE_FLOW, b"<result>OK</result>\0"));
        let shared = shared_transport(mock);
        let mut session = XmlSession::new(shared);
        let answer = session.send_command("<da>CMD:START</da>").unwrap();
        assert_eq!(answer, "<result>OK</result>");
    }

    #[test]
    fn bad_magic_poisons_session() {
        let mut mock = MockTransport::new();
        mock.push_rx(&[0xDE, 0xAD, 0xBE, 0xEF, 0x01, 0, 0, 0, 0, 0, 0, 0]);
        let shared = shared_transport(mock);
        let mut session = XmlSession::new(shared);
        let err = session.send_command("<da>CMD:START</da>").unwrap_err();
        assert_eq!(err.kind, ErrorKind::Protocol);
        assert!(!session.is_usable());
        // 帧边界坏掉后，后续命令一律直接失败
        let err = session.send_command("<da>CMD:START</da>").unwrap_err();
        assert_eq!(err.kind, ErrorKind::Protocol);
    }

    #[test]
    fn empty_rx_is_timeout_not_poisoned() {
        let mock = MockTransport::new();
        let shared = shared_transport(mock);
        let mut session = XmlSession::new(shared);
        session.set_timeout_ms(1);
        let err = session.send_command("<da>CMD:START</da>").unwrap_err();
        assert_eq!(err.kind, ErrorKind::Timeout);
        assert!(session.is_usable()); // 一个字节都没收到：帧边界仍可信
    }

    #[test]
    fn data_packet_keeps_nul_bytes() {
        let mut mock = MockTransport::new();
        let payload = vec![0x00, 0x01, 0x00, 0xFF];
        mock.push_rx(&framed(XML_DATA_TYPE_FLOW, &payload));
        let shared = shared_transport(mock);
        let mut session = XmlSession::new(shared);
        let got = session.read_data_packet().unwrap();
        assert_eq!(got, payload); // 0x00 不被削尾
    }

    #[test]
    fn send_data_packet_rejects_oversize_payload() {
        let mut mock = MockTransport::new();
        mock.set_max_write_packet(4);
        let shared = shared_transport(mock);
        let mut session = XmlSession::new(shared);
        let err = session.send_data_packet(&[0u8; 8]).unwrap_err();
        assert_eq!(err.kind, ErrorKind::InvalidInput);
    }
}
