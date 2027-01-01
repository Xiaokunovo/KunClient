//! Firehose 协议客户端 —— 移植自 `src/cpp/protocol/Firehose.cpp`（产品线实测规格）。
//!
//! 已对齐：`transact`/`receive_response`（累积帧上限 8 MiB XML + 4 MiB 消息、单帧 ≤2 MiB、
//! ≤1024 帧）、`configure`（8 MiB 申请 → NAK 降档重试）、`getstorageinfo`（两次尝试 +
//! clear 丢迟到帧）、RAW 读/写（16 帧等 rawmode ACK；写块超时 = 15s + 字节×1000/11520）、
//! `<erase>`（2 GiB 分片 + 擦除前后多点哨兵回读校验，假擦除 → Err）、`<patch>`、
//! `setbootablestoragedrive`、`<power>`（fire-and-close，未收到 ACK 按已提交处理）。
//!
//! 未移植（明确失败而非静默假成功）：OPPO VIP（`initialize_oplus_vip`/VIP 分区请求流/
//! 签名文件解析）—— 里程碑 M3；真机串口后端 —— M2（`transport::Transport` 已就绪）。
//!
//! 与 C++ 的刻意偏差（Rust 化表达，行为不变）：
//!   · `erase()` 返回 `Result<EraseOutcome>`：`Ok(Verified|Unverified)` 表示命令被接受，
//!     `Err` 表示命令层失败 / 「假擦除」（哨兵证明数据仍在）。C++ 用
//!     `EraseOutcome::Failed` + error 字符串表达同一语义。

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use kun_core::{DeviceInfo, Error, ErrorKind, Result, StorageType};
use kun_core::xml::scan_start_elements;
use kun_storage::lun_capacity::parse_lun_sizes;

use crate::chip;
use crate::transport::Transport;
use crate::vip::{self, VipIdentity};
use crate::{Callbacks, LogCallback, ProgressCallback};

const MAX_FRAME_BYTES: usize = 2 * 1024 * 1024;
const MAX_ACCUMULATED_XML_BYTES: usize = 8 * 1024 * 1024;
const MAX_ACCUMULATED_MESSAGE_CHARS: usize = 4 * 1024 * 1024;
const MAX_FRAMES_PER_RESPONSE: usize = 1024;
/// RAW 写/读的初始 payload 上限：**往大了要**（设备取 min(申请, 支持)，申请小永远拿不到大分片）。
const INITIAL_MAX_PAYLOAD: u64 = 8 * 1024 * 1024;
const MAX_PAYLOAD_CAP: u64 = 16 * 1024 * 1024;
const MIN_PAYLOAD: u64 = 4096;
/// 单次 RAW 读取的请求上限：必须**小于串口传输层的填充预算（4 MiB）**。
/// 否则 `read_exactly(8 MiB)` 会永远等不到足够的缓冲而超时，设备继续推送剩余
/// 数据会把 Firehose 卡死（真机 2026-11-28：`sens-read` 读 8 MiB persist 的故障）。
pub const READ_CHUNK_CAP: u64 = 1024 * 1024;
/// 单条 `<erase>` 最大分片（2 GiB）：loader 对大范围擦除不会 NAK，只会擦前面一段。
const ERASE_SLICE_BYTES: u64 = 2u64 << 30;

#[derive(Debug, Default, Clone)]
pub struct FirehoseResponse {
    pub ack: bool,
    pub nak: bool,
    pub raw_mode: bool,
    pub negotiated_payload: u64,
    pub messages: Vec<String>,
    pub xml: String,
}

impl FirehoseResponse {
    fn joined_messages(&self) -> String {
        if self.messages.is_empty() {
            "目标返回 NAK".to_string()
        } else {
            self.messages.join(" | ")
        }
    }
}

/// 解析一个 Firehose 帧（`<?xml…?><data>…</data>`）为结构化响应。
/// XML 损坏时 messages 追加解析错误（与 C++ `parseResponse` 行为一致）。
pub fn parse_response(frame: &[u8]) -> FirehoseResponse {
    let mut result = FirehoseResponse::default();
    let xml_start = find_subslice(frame, b"<?xml")
        .or_else(|| find_subslice(frame, b"<data"))
        .unwrap_or(0);
    let xml_frame = &frame[xml_start..];
    result.xml = String::from_utf8_lossy(xml_frame).into_owned();

    match scan_start_elements(xml_frame) {
        Ok(elements) => {
            for element in &elements {
                for (name, value) in &element.attributes {
                    if name.eq_ignore_ascii_case("value") {
                        if value.eq_ignore_ascii_case("ack") {
                            result.ack = true;
                        } else if value.eq_ignore_ascii_case("nak") {
                            result.nak = true;
                        } else {
                            result.messages.push(value.clone());
                        }
                    }
                    if name.eq_ignore_ascii_case("rawmode") {
                        result.raw_mode = value.eq_ignore_ascii_case("true");
                    }
                    if name.eq_ignore_ascii_case("MaxPayloadSizeToTargetInBytes") {
                        if let Ok(payload) = value.parse::<u64>() {
                            result.negotiated_payload = payload;
                        }
                    }
                }
            }
        }
        Err(err) => {
            result.messages.push(err.message);
        }
    }
    result
}

/// OPPO programmer 会把该行当普通日志吐出 —— 它是传输层噪声，不算操作失败。
fn is_benign_firehose_noise(message: &str) -> bool {
    message
        .trim()
        .eq_ignore_ascii_case("ERROR: Failed to read XML command 0")
}

fn xml_envelope(element: &str) -> String {
    format!("<?xml version=\"1.0\" ?><data>{element}</data>")
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// 设备在 configure NAK 日志里报实际 payload 上限（属性名大小写随 programmer 而异）：
/// `MaxPayloadSizeToTargetInBytesSupported = 1048576`。找不到返回 None。
pub fn parse_supported_payload(messages: &[String]) -> Option<u64> {
    const KEY: &str = "maxpayloadsizetotargetinbytessupported";
    for message in messages {
        let lower = message.to_lowercase();
        let Some(pos) = lower.find(KEY) else { continue };
        let after = lower[pos + KEY.len()..].trim_start_matches([' ', '\t']);
        let Some(after) = after.strip_prefix('=') else { continue };
        let digits: String = after
            .trim_start_matches([' ', '\t'])
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if let Ok(value) = digits.parse::<u64>() {
            if value >= MIN_PAYLOAD {
                return Some(value);
            }
        }
    }
    None
}

fn is_all_zero(data: &[u8]) -> bool {
    !data.is_empty() && data.iter().all(|&b| b == 0)
}

fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.2} {}", UNITS[unit])
    }
}

fn throughput_text(bytes: u64, elapsed_ms: u64) -> String {
    if bytes == 0 {
        return "0 MiB/s".to_string();
    }
    let seconds = elapsed_ms.max(1) as f64 / 1000.0;
    let mib = bytes as f64 / (1024.0 * 1024.0);
    format!("{:.1} MiB/s", mib / seconds)
}

/// 擦除验证结论。`Failed` 的语义通过 `Err` 表达（消息含用户可读说明）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EraseOutcome {
    /// loader 回 ACK，哨兵全部变化或清零 —— 不保证整段已清空，但证据一致。
    Verified,
    /// loader 回 ACK，但哨兵基线缺失 / 回读失败，结果未校验。
    Unverified,
}

/// RAW 模式尝试结果：`Rejected` 不报错 —— VIP 身份回退链需要「这个身份没过」继续试下一个。
#[derive(Debug, Clone)]
enum RawModeOutcome {
    Entered,
    Rejected(String),
}

/// RAW 操作种类（身份回退链与日志用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RawOperation {
    Read,
    Program,
}

impl RawOperation {
    fn vip_log(self) -> &'static str {
        match self {
            Self::Read => "VIP READ",
            Self::Program => "VIP PROGRAM",
        }
    }
    fn cn(self) -> &'static str {
        match self {
            Self::Read => "读取",
            Self::Program => "写入",
        }
    }
}

/// 擦除哨兵回读的三态结论。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sentinel {
    /// 内容变化或清零（before 必须非零，零没有证明力）。
    Changed,
    /// 两次回读都等于 before —— erase 没有真正落地。
    Unchanged,
    /// 回读失败 / before 全零 —— 无证明力，不判成败。
    Unreadable,
}

pub struct FirehoseClient<'a, T: Transport> {
    transport: &'a mut T,
    cancelled: &'a AtomicBool,
    log: LogCallback,
    progress: ProgressCallback,
    maximum_payload: u64,
    lun_storage_bytes: BTreeMap<u32, u64>,
    storage_info_query_lun: i64,
    detected_serial: String,
    detected_chip_id: String,
    detected_model: String,
    detected_storage_type: String,
    detected_storage_product: String,
    detected_storage_vendor: String,
    detected_storage_bytes: u64,
    /// 字库牌子（MiUfsProbe 同口径的 rawLine 兜底）要用整包回文，见 observed_text。
    observed_messages: Vec<String>,
    quiet_xml_log: bool,
    quiet_xml_count: u64,
    quiet_xml_first: Option<String>,
    oplus_vip: bool,
    vip_signed_filenames: BTreeMap<String, String>,
    erase_sentinel_wait_ms: u64,
}

impl<'a, T: Transport> FirehoseClient<'a, T> {
    pub fn new(transport: &'a mut T, cancelled: &'a AtomicBool, callbacks: Callbacks) -> Self {
        Self {
            transport,
            cancelled,
            log: callbacks.log,
            progress: callbacks.progress,
            maximum_payload: INITIAL_MAX_PAYLOAD,
            lun_storage_bytes: BTreeMap::new(),
            storage_info_query_lun: -1,
            detected_serial: String::new(),
            detected_chip_id: String::new(),
            detected_model: String::new(),
            detected_storage_type: String::new(),
            detected_storage_product: String::new(),
            detected_storage_vendor: String::new(),
            detected_storage_bytes: 0,
            observed_messages: Vec::new(),
            quiet_xml_log: false,
            quiet_xml_count: 0,
            quiet_xml_first: None,
            oplus_vip: false,
            vip_signed_filenames: BTreeMap::new(),
            erase_sentinel_wait_ms: 350,
        }
    }

    /// 当前协商出的 payload 上限（RAW 分片依据）。
    pub fn maximum_payload(&self) -> u64 {
        self.maximum_payload
    }

    /// 灌入 configure 阶段协商出的 payload 上限。
    ///
    /// CLI 在 `configure_storage` 之后才创建自己的 FirehoseClient，构造函数里还是
    /// 默认的 8 MiB；不把协商结果传进来，读路径会按 8 MiB 请求而撞上传输层 4 MiB
    /// 缓冲上限。写路径同理（虽然串口写会自行分批）。
    pub fn set_maximum_payload(&mut self, value: u64) {
        if value >= MIN_PAYLOAD {
            self.maximum_payload = value.min(MAX_PAYLOAD_CAP);
        }
    }

    /// OPPO VIP 会话是否已初始化（initialize_oplus_vip 成功后为 true）。
    pub fn oplus_vip(&self) -> bool {
        self.oplus_vip
    }

    /// 擦除哨兵回读前的 UFS UNMAP 落地窗口（80..=500ms，默认 350）。
    pub fn set_erase_sentinel_wait_ms(&mut self, wait_ms: u64) {
        self.erase_sentinel_wait_ms = wait_ms.clamp(80, 500);
    }

    /// 接管现有 VIP 会话：仅解析 Digest 元数据并标记 VIP 模式（不发送任何数据）。
    pub fn resume_oplus_vip(&mut self, digest_path: &str) {
        self.vip_signed_filenames = vip::parse_vip_signed_filenames(Path::new(digest_path));
        self.oplus_vip = true;
        if !self.vip_signed_filenames.is_empty() {
            self.log_line(&format!(
                "已接管现有 OPPO VIP Firehose 会话，载入 {} 个签名标签",
                self.vip_signed_filenames.len()
            ));
        } else {
            self.log_line("已接管现有 OPPO VIP Firehose 会话（Digest 元数据为空）");
        }
    }

    pub fn detected_storage_type(&self) -> &str {
        &self.detected_storage_type
    }
    pub fn detected_storage_product(&self) -> &str {
        &self.detected_storage_product
    }
    pub fn detected_storage_vendor(&self) -> &str {
        &self.detected_storage_vendor
    }
    pub fn detected_chip_serial(&self) -> &str {
        &self.detected_serial
    }
    pub fn lun_storage_bytes(&self, lun: u32) -> Option<u64> {
        self.lun_storage_bytes.get(&lun).copied()
    }

    /// 至今观测到的全部 loader 日志行（按到达顺序，最多 4096 条）。
    ///
    /// 字库牌子（`kun_edl::storage_brand`，MiUfsProbe 同口径）要拿整包回文再解析，
    /// 只看逐行解析会漏掉厂商名跨行 / 带引号截断等形态。
    pub fn observed_messages(&self) -> &[String] {
        &self.observed_messages
    }

    /// 整包回文（按行拼接），给 `storage_brand::parse_storage_brand` 当兜底文本。
    pub fn observed_text(&self) -> String {
        self.observed_messages.join("\n")
    }

    /// 降级逐帧 XML 日志：首条打印，后续仅计数（刷写期调用，结束时读 summary）。
    pub fn set_quiet_xml_log(&mut self, on: bool) {
        self.quiet_xml_log = on;
        self.quiet_xml_count = 0;
        if !on {
            self.quiet_xml_first = None;
        }
    }
    pub fn quiet_xml_count(&self) -> u64 {
        self.quiet_xml_count
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    fn log_line(&mut self, line: &str) {
        if let Some(log) = self.log.as_ref() {
            log(line);
        }
    }

    fn progress(&mut self, completed: u64, total: u64) {
        if let Some(progress) = self.progress.as_ref() {
            progress(completed.min(total), total);
        }
    }

    // ---------------------------------------------------------------- 帧层

    fn transact(&mut self, xml: &str, timeout_ms: u64) -> Result<FirehoseResponse> {
        // 与 C++ `FirehoseClient::transact` 一致：任一步失败都丢掉传输层残留。
        // 尤其是 NOP 就绪探测：设备启动慢时上一条命令的迟到帧若留到下一次探测，
        // 会被误当成本次响应；清掉后每次探测都是干净的一问一答。
        if let Err(err) = self.transport.write_all(xml.as_bytes(), 8_000.min(timeout_ms)) {
            self.transport.clear();
            return Err(err);
        }
        match self.receive_response(timeout_ms) {
            Ok(response) => Ok(response),
            Err(err) => {
                self.transport.clear();
                Err(err)
            }
        }
    }

    /// 读帧直到见到 ACK 或 NAK；累积量超限 / 帧数超限报协议错误。
    fn receive_response(&mut self, timeout_ms: u64) -> Result<FirehoseResponse> {
        let mut merged = FirehoseResponse::default();
        let started = Instant::now();
        let mut accumulated_xml = 0usize;
        let mut accumulated_messages = 0usize;
        for _ in 0..MAX_FRAMES_PER_RESPONSE {
            let elapsed = started.elapsed().as_millis() as u64;
            let remaining = timeout_ms.saturating_sub(elapsed);
            if remaining == 0 {
                return Err(Error::timeout("等待 Firehose ACK 超时"));
            }
            let frame = self.transport.read_until(b"</data>", MAX_FRAME_BYTES, remaining)?;
            let current = parse_response(&frame);
            self.observe_messages(&current.messages);
            accumulated_xml += current.xml.len() * 2; // UTF-16 口径，与 C++ sizeof(QChar) 一致
            accumulated_messages += current.messages.iter().map(|m| m.chars().count()).sum::<usize>();
            if accumulated_xml > MAX_ACCUMULATED_XML_BYTES
                || accumulated_messages > MAX_ACCUMULATED_MESSAGE_CHARS
            {
                return Err(Error::protocol(format!(
                    "Firehose 日志帧累计超限（>{} MiB），已中止",
                    MAX_ACCUMULATED_XML_BYTES / (1024 * 1024)
                )));
            }
            for message in &current.messages {
                if is_benign_firehose_noise(message) {
                    continue;
                }
                if self.quiet_xml_log {
                    self.quiet_xml_count += 1;
                    if self.quiet_xml_first.is_none() {
                        self.quiet_xml_first = Some(message.clone());
                        self.log_line(&format!("Firehose: {message}"));
                    }
                } else {
                    self.log_line(&format!("Firehose: {message}"));
                }
            }
            merged.xml.push_str(&current.xml);
            merged.messages.extend(current.messages);
            merged.ack |= current.ack;
            merged.nak |= current.nak;
            merged.raw_mode = current.raw_mode;
            if current.negotiated_payload > 0 {
                merged.negotiated_payload = current.negotiated_payload;
            }
            if current.ack || current.nak {
                return Ok(merged);
            }
        }
        Err(Error::protocol("Firehose 日志帧超过 1024，未发现 ACK/NAK"))
    }

    fn check_ack(&self, response: &FirehoseResponse, operation: &str) -> Result<()> {
        if response.ack && !response.nak {
            return Ok(());
        }
        Err(Error::protocol(format!(
            "{operation}失败：{}",
            response.joined_messages()
        )))
    }

    /// 单次身份下的 RAW 模式尝试（写命令 + 16 帧等待）。
    ///
    /// 返回 `Rejected` 而不是报错 —— VIP 身份回退链需要「这个身份没过」继续尝试下一个。
    /// 特殊情况：收到不带 `rawmode` 的 ACK = 迟到帧（上一条命令），继续等待；见到则明确
    /// 判为协议失步（走 Rejected），而不是静默当成功。
    fn try_raw_mode(&mut self, command: &str) -> Result<RawModeOutcome> {
        self.transport.write_all(command.as_bytes(), 8_000)?;
        let started = Instant::now();
        let mut last_reject = String::new();
        let mut saw_ack_without_raw_mode = false;
        for _ in 0..16 {
            let remaining = 10_000u64.saturating_sub(started.elapsed().as_millis() as u64);
            if remaining == 0 {
                break;
            }
            let current = match self.receive_response(remaining) {
                Ok(response) => response,
                // 收到过「不带 rawmode 的 ACK」后又等不到后续帧 = 协议失步：
                // 按 Rejected 返回，让身份回退链/调用方拿到明确原因，而不是把
                // 超时错误直接向上抛（那样 enter_raw_mode 的 ? 会中断整条回退链）。
                Err(err) if saw_ack_without_raw_mode && err.is(ErrorKind::Timeout) => {
                    return Ok(RawModeOutcome::Rejected(last_reject));
                }
                Err(err) => return Err(err),
            };
            if current.nak {
                return Ok(RawModeOutcome::Rejected(current.joined_messages()));
            }
            if current.ack && current.raw_mode {
                return Ok(RawModeOutcome::Entered);
            }
            if current.ack {
                saw_ack_without_raw_mode = true;
                self.log_line("收到不带 rawmode 的 ACK —— 按迟到帧处理，继续等待 RAW ACK");
                last_reject = "协议失步：收到不带 rawmode 的 ACK（疑似上一条命令迟到）。\
                               请重新连接设备后再试；若持续出现请反馈完整日志。"
                    .to_string();
            }
        }
        if saw_ack_without_raw_mode {
            return Ok(RawModeOutcome::Rejected(last_reject));
        }
        Ok(RawModeOutcome::Rejected(last_reject))
    }

    /// 遍历身份回退链，直到设备进入 RAW 模式；全部身份失败则报错。
    /// 非 VIP 会话恒为单身份（与 C++ identities={{}} 一致），行为不变。
    fn enter_raw_mode(
        &mut self,
        operation: RawOperation,
        identities: &[VipIdentity],
        attributes_for: impl Fn(&VipIdentity) -> String,
        command_for: impl Fn(&str) -> String,
    ) -> Result<()> {
        let vip_mode = self.oplus_vip;
        let mut last_reject = String::new();
        for (index, identity) in identities.iter().enumerate() {
            let attributes = attributes_for(identity);
            if vip_mode {
                if identity.label.is_empty() {
                    self.log_line(&format!("{}：尝试无标签身份", operation.vip_log()));
                } else if identity.filename.is_empty() {
                    self.log_line(&format!(
                        "{}：label={}，无 filename",
                        operation.vip_log(),
                        identity.label
                    ));
                } else {
                    self.log_line(&format!(
                        "{}：label={}，filename={}",
                        operation.vip_log(),
                        identity.label,
                        identity.filename
                    ));
                }
            }
            let command = command_for(&attributes);
            match self.try_raw_mode(&command)? {
                RawModeOutcome::Entered => return Ok(()),
                RawModeOutcome::Rejected(reason) => {
                    if !reason.is_empty() {
                        last_reject = reason;
                    }
                    if vip_mode && index + 1 < identities.len() {
                        self.log_line(&format!("{}：当前身份未通过，继续尝试", operation.vip_log()));
                    }
                }
            }
        }
        Err(Error::protocol(if last_reject.starts_with("协议失步") {
            last_reject
        } else if last_reject.is_empty() {
            format!("设备未进入 RAW {} 模式", operation.cn())
        } else {
            format!("进入{}模式失败：{last_reject}", operation.cn())
        }))
    }

    // ------------------------------------------------------------- 配置/探测

    /// 配置存储。最多两次：首次按主机上限 8 MiB；若设备在 NAK 日志里报上限则降档重试。
    /// 先大后小是刻意的：设备取 min(申请, 支持)，申请小了不可能再拿回大分片。
    pub fn configure(&mut self, storage: StorageType) -> Result<()> {
        let memory = storage.as_str();
        let mut last_response = None;
        for attempt in 0..2 {
            let command = xml_envelope(&format!(
                "<configure MemoryName=\"{memory}\" Verbose=\"0\" AlwaysValidate=\"0\" \
                 MaxPayloadSizeToTargetInBytes=\"{}\" ZlpAwareHost=\"1\" SkipStorageInit=\"0\" \
                 CheckDevinfo=\"0\" EnableFlash=\"1\" />",
                self.maximum_payload
            ));
            let response = self.transact(&command, 8_000)?;
            if response.negotiated_payload > 0 {
                self.maximum_payload = response.negotiated_payload.clamp(MIN_PAYLOAD, MAX_PAYLOAD_CAP);
            }
            if response.ack && !response.nak {
                self.log_line(&format!(
                    "Firehose 已配置，Payload {} KiB",
                    self.maximum_payload / 1024
                ));
                return Ok(());
            }
            // 设备要求先完成小米 `<sig>` 认证时，换 Payload 重试没有意义：
            // 直接把设备原文交回调用方做认证判断，避免误导性的
            //「configure 未通过，降档重试」与多一轮等待。
            let message = response.joined_messages();
            let lower = message.to_ascii_lowercase();
            if lower.contains("only nop and sig tag") || lower.contains("before authentication") {
                return Err(Error::protocol(format!("配置存储失败：{message}")));
            }
            if attempt == 0 {
                let supported = parse_supported_payload(&response.messages);
                self.maximum_payload = match supported {
                    Some(value) if value < self.maximum_payload => value,
                    _ => 1024 * 1024,
                };
                self.log_line(&format!(
                    "configure 未通过，Payload 上限降为 {} KiB 重试",
                    self.maximum_payload / 1024
                ));
            }
            last_response = Some(response);
        }
        let response = last_response.expect("loop ran at least once");
        Err(Error::protocol(format!(
            "配置存储失败：{}",
            response.joined_messages()
        )))
    }

    /// `NOP value="ping"` —— 探活。
    pub fn ping(&mut self, timeout_ms: u64) -> Result<()> {
        let response = self.transact(&xml_envelope("<nop value=\"ping\" />"), timeout_ms.max(50))?;
        self.check_ack(&response, "NOP")
    }

    /// 等待 Firehose 就绪：按短超时逐级试探 `<nop>`，设备一应答立刻返回。
    ///
    /// programmer 从 Sahara DONE 到能应答 NOP 的启动时间随固件/平台差异很大，
    /// C++ `EdlWorker` 用 `{120,180,300,600,1200}` ms 递进试探来覆盖这段空窗。
    /// 多镜像 `9008devprg` 在部分平台启动更慢，这里把尾档延长到 3s/4s，
    /// 总预算约 13s；快固件通常第一档就通过，不会因为表长而变慢。
    ///
    /// 单次失败不立即判死：设备可能只是还没启动完。失败帧由 [`Self::transact`]
    /// 清掉，避免迟到的 ACK/半帧污染下一次探测。
    pub fn wait_until_ready(&mut self, timeouts_ms: &[u64]) -> Result<()> {
        if timeouts_ms.is_empty() {
            return Err(Error::invalid_input("Firehose 就绪探测超时表为空"));
        }
        self.log_line("等待 Firehose 就绪（NOP 探测）…");
        let started = Instant::now();
        let mut last_error = Error::timeout("等待 Firehose 就绪超时");
        for (index, &timeout) in timeouts_ms.iter().enumerate() {
            if self.is_cancelled() {
                return Err(Error::cancelled());
            }
            match self.ping(timeout) {
                Ok(()) => {
                    self.log_line(&format!(
                        "Firehose 已就绪（第 {} 次 NOP，{} ms）",
                        index + 1,
                        timeout.max(50)
                    ));
                    return Ok(());
                }
                Err(err) if err.is(kun_core::ErrorKind::Cancelled) => return Err(err),
                Err(err) => last_error = err,
            }
        }
        Err(Error::new(
            last_error.kind,
            format!(
                "Firehose 启动检查失败（已等待 {} ms，programmer 未应答 NOP）：{last_error}",
                started.elapsed().as_millis()
            ),
        ))
    }

    /// 查询 LUN 存储信息；返回该 LUN 的字节容量（0 = 查询成功但 loader 未返回容量）。
    /// 失败时清空传输缓冲重试一次（丢迟到帧）。
    pub fn get_storage_info(&mut self, lun: u32) -> Result<u64> {
        self.storage_info_query_lun = lun as i64;
        let command = xml_envelope(&format!(
            "<getstorageinfo physical_partition_number=\"{lun}\" />"
        ));
        let mut last_error = Error::protocol("获取存储信息失败");
        for attempt in 0..2 {
            let outcome = self
                .transact(&command, 20_000)
                .and_then(|r| self.check_ack(&r, "获取存储信息"));
            match outcome {
                Ok(()) => {
                    self.storage_info_query_lun = -1;
                    return Ok(self.lun_storage_bytes.get(&lun).copied().unwrap_or(0));
                }
                Err(err) => {
                    if attempt == 0 {
                        self.log_line(&format!(
                            "getstorageinfo 失败（{err}），丢弃迟到帧，重试一次"
                        ));
                        self.transport.clear();
                    }
                    last_error = err;
                }
            }
        }
        self.storage_info_query_lun = -1;
        Err(last_error)
    }

    // ------------------------------------------------------------- OPPO VIP

    /// OPPO VIP 初始化（Digest → Verify → Sign → SHA-256 Init → VIP Configure）。
    /// 对应 C++ `initializeOplusVip`；任何步骤失败立即中止（VIP 链必须完整）。
    pub fn initialize_oplus_vip(
        &mut self,
        digest_path: &str,
        signature_path: &str,
        storage: StorageType,
    ) -> Result<()> {
        self.vip_signed_filenames = vip::parse_vip_signed_filenames(Path::new(digest_path));
        if !self.vip_signed_filenames.is_empty() {
            self.log_line(&format!(
                "VIP Digest 元数据已解析：{} 个标签",
                self.vip_signed_filenames.len()
            ));
        }
        self.progress(0, 5);
        self.log_line("OPPO VIP 1/5：等待请求并发送 Digest");
        self.send_initial_vip_partition(digest_path)?;
        self.progress(1, 5);

        let response = self.transact(
            &xml_envelope("<verify value=\"ping\" EnableVip=\"1\"/>"),
            15_000,
        )?;
        self.log_line("OPPO VIP 2/5：VIP Verify");
        self.check_ack(&response, "VIP Verify")?;
        self.progress(2, 5);

        self.log_line("OPPO VIP 3/5：发送 Sign");
        self.send_vip_file(signature_path, "Sign")?;
        self.progress(3, 5);

        let response = self.transact(
            &xml_envelope("<sha256init Verbose=\"1\"/>"),
            15_000,
        )?;
        self.log_line("OPPO VIP 4/5：SHA-256 Init");
        self.check_ack(&response, "SHA-256 Init")?;
        self.progress(4, 5);

        // VIP Configure：与 configure 同一降档语义（MaxDigestTableSizeInBytes=8192 必带）
        self.log_line("OPPO VIP 5/5：Configure");
        let mut last_response = None;
        for attempt in 0..2 {
            let command = xml_envelope(&format!(
                "<configure MemoryName=\"{memory}\" Verbose=\"0\" AlwaysValidate=\"0\" \
                 MaxDigestTableSizeInBytes=\"8192\" MaxPayloadSizeToTargetInBytes=\"{payload}\" \
                 ZlpAwareHost=\"1\" SkipStorageInit=\"0\" CheckDevinfo=\"0\" EnableFlash=\"1\" />",
                memory = storage.as_str(),
                payload = self.maximum_payload,
            ));
            let response = self.transact(&command, 20_000)?;
            if response.ack && !response.nak {
                last_response = Some(response);
                break;
            }
            if attempt == 0 {
                let supported = parse_supported_payload(&response.messages);
                self.maximum_payload = match supported {
                    Some(value) if value < self.maximum_payload => value,
                    _ => 1024 * 1024,
                };
                self.log_line(&format!(
                    "VIP Configure 被拒，Payload 降档到 {} KiB 重试",
                    self.maximum_payload / 1024
                ));
            }
            last_response = Some(response);
        }
        let response = last_response.expect("VIP configure 循环至少执行一次");
        self.check_ack(&response, "VIP Configure")?;
        if response.negotiated_payload > 0 {
            self.maximum_payload = response.negotiated_payload.clamp(MIN_PAYLOAD, MAX_PAYLOAD_CAP);
        }
        self.progress(5, 5);
        self.oplus_vip = true;
        self.log_line("OPPO VIP 原生协议初始化完成");
        Ok(())
    }

    /// 小米 `<sig>` 认证（适用于 Snapdragon 888 及更早的小米机型）。
    ///
    /// ## 协议
    ///
    /// 对齐 **edl9008**（`Xiaomi::sendSig` / `authNoAuth`）与 **Shawu Tool**
    /// （`FirehoseProtocol.SendSigAsync` / `SendMiAuthAsync`）：
    ///
    /// 1. 发完整 XML 命令：
    ///    `<?xml version="1.0" ?><data><sig TargetName="sig" size_in_bytes="256" verbose="1" /></data>`
    ///    → 等设备 ACK（不要求 ACK 带 `rawmode` 属性）；
    /// 2. 紧接着发 256 字节签名，等最终响应；
    /// 3. 响应为 ACK，或响应文本含 `EDL Authenticated` / `Authenticated==, TRUE`
    ///    （即使帧是 NAK，Shawu 也按认证成功处理）即视为通过。
    ///
    /// 🔴 **不能先发 `<sig TargetName="req"/>`**：
    /// 参考实现的 `RequestChallenge` / `GetBlob` 只用于「需要先拿 challenge 再外部签名」的
    /// 自定义签名场景，内置免授权签名是静态的、直接 `sig` 即可。
    /// 855（SM8150）等老加载器对 req 的响应并不统一：多发这一步会被拒绝或
    /// 一直等不到 ACK，表现为「正在尝试兼容签名（1/5）」后超时中断。
    ///
    /// 🔴 **XML 必须带 `<?xml ...?><data>...</data>` 包装**：
    /// edl9008 与 Shawu Tool 都是发完整 XML 命令；裸 `<sig .../>` 会被 loader
    /// 当成非法 XML 丢弃/不回应，表现为前导等待超时。
    ///
    /// ## 为什么签名是内置的
    ///
    /// 这些是公开流传的**免授权签名**（来自 edl9008 / Shawu Tool 的 `sig1..sig5`，
    /// 原始来源为高通工具箱 `QCEDLSENDFH-MI_NOAUTH`）。小米 888 及更早的 Firehose
    /// 只校验「是不是已知的合法签名」，不绑定具体 challenge，所以一组通用签名能过多个机型。
    /// 新机型（8 Gen 1 之后）改了校验方式，这组签名不再有效 ——
    /// 那种情况必须走用户提供的签名。
    ///
    /// ## 顺序
    ///
    /// 按参考工具顺序逐个尝试（`sig1..sig5`），第一个被接受就停。
    ///
    /// 2026-12-27 真机反馈（小米 855 / SM8150）：只有第 1 个签名失败就放弃时，
    /// 用户永远试不到后面的兼容签名（不同年代的 loader 校验的公钥不同）。
    /// 认证门只接受 `nop` 与 `sig`，对未通过签名再次发送 `<sig>` 是协议允许的
    /// （对齐 edl9008 `authNoAuth` 的「按顺序尝试」），所以无论上一条是 NAK 还是
    /// 传输超时都继续尝试下一个；只有取消才中断。错误**永不向上抛** —— 否则外层
    /// 会当成「引导后重新枚举」重连再来一遍。全部失败时返回「未通过」，由上层
    /// 给出需要自定义签名 / 换引导的明确提示。
    pub fn authenticate_xiaomi_builtin(&mut self) -> Result<bool> {
        let total = crate::xiaomi_sig::BUILTIN_SIGNATURES.len();
        for (index, encoded) in crate::xiaomi_sig::BUILTIN_SIGNATURES.iter().enumerate() {
            if self.is_cancelled() {
                return Err(Error::cancelled());
            }
            let Some(signature) = crate::xiaomi_sig::decode_builtin(encoded) else {
                continue;
            };
            self.log_line(&format!(
                "小米签名：尝试内置兼容签名 #{}/{}",
                index + 1,
                total
            ));
            match self.authenticate_xiaomi_signature(&signature) {
                Ok(true) => {
                    self.log_line(&format!("小米签名：第 {} 个被接受", index + 1));
                    return Ok(true);
                }
                Ok(false) => continue,
                Err(err) => {
                    if self.is_cancelled() {
                        return Err(Error::cancelled());
                    }
                    self.log_line(&format!(
                        "小米签名：第 {}/{total} 个内置签名未通过（{}），继续尝试下一个",
                        index + 1,
                        err.message
                    ));
                    continue;
                }
            }
        }
        self.log_line(&format!("小米签名：{total} 个内置兼容签名全部未通过"));
        Ok(false)
    }

    /// 用一份**用户提供**的签名做小米认证（256 字节）。
    ///
    /// 与内置免授权签名一样：发完整 XML 命令
    /// `<?xml version="1.0" ?><data><sig TargetName="sig" size_in_bytes="256" verbose="1" /></data>`
    /// 等 ACK，再发 256 字节签名本体；不要先发 `<sig TargetName="req"/>`
    /// （855 等加载器不支持/不应答）。
    pub fn authenticate_xiaomi_signature(&mut self, signature: &[u8]) -> Result<bool> {
        if signature.len() != crate::xiaomi_sig::SIGNATURE_LENGTH {
            return Err(Error::invalid_input(format!(
                "小米签名长度必须是 {} 字节，实际 {}",
                crate::xiaomi_sig::SIGNATURE_LENGTH,
                signature.len()
            )));
        }

        // 第一步：发完整 XML 的 <sig> 声明（edl9008 / Shawu 均带 <?xml?><data> 包装）。
        let preamble = xml_envelope(&format!(
            r#"<sig TargetName="sig" size_in_bytes="{}" verbose="1" />"#,
            crate::xiaomi_sig::SIGNATURE_LENGTH
        ));
        self.transport.write_all(preamble.as_bytes(), 8_000)?;
        let response = match self.receive_response(5_000) {
            Ok(response) => response,
            Err(err) if err.is(ErrorKind::Timeout) => {
                // 参考工具对无应答也直接尝试下一条；不要把超时抛给外层触发重连。
                self.log_line("小米签名：设备未应答 sig 前导（超时）");
                return Ok(false);
            }
            Err(err) => return Err(err),
        };
        if response.nak || !response.ack {
            // 设备拒绝前导：可能是机型不支持，或上一条签名后链路已重置。
            // 只截断到 120 字符：设备的 NAK 文本可能很长，日志会折行糊成一片。
            let shown: String = response.joined_messages().chars().take(120).collect();
            self.log_line(&format!("小米签名：设备拒绝（{shown}）"));
            return Ok(false);
        }

        // 第二步：发签名本体，等最终响应。
        // 不能要求 ACK 一定带 rawmode：参考实现只等 ACK/文本响应本身。
        self.transport.write_all(signature, 30_000)?;
        let response = match self.receive_response(5_000) {
            Ok(response) => response,
            Err(err) if err.is(ErrorKind::Timeout) => {
                self.log_line("小米签名：签名本体发出后等待响应超时");
                return Ok(false);
            }
            Err(err) => return Err(err),
        };

        let response_text = format!("{}\n{}", response.xml, response.joined_messages());
        let lower = response_text.to_ascii_lowercase();
        let authenticated_text = lower.contains("edl authenticated")
            || lower.contains("authenticated==, true")
            || lower.contains("authentication successful")
            || lower.contains("authenticated: true")
            || lower.contains("authenticated=true");
        if (response.ack && !response.nak) || authenticated_text {
            if authenticated_text {
                self.log_line("小米签名：设备确认已认证");
            }
            Ok(true)
        } else {
            if self.is_cancelled() {
                return Err(Error::cancelled());
            }
            let shown: String = response_text
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(120)
                .collect();
            self.log_line(&format!("小米签名：设备拒绝（{shown}）"));
            Ok(false)
        }
    }

    fn send_vip_file(&mut self, path: &str, label: &str) -> Result<()> {
        let payload = std::fs::read(path)
            .map_err(|e| Error::io(format!("打开 {label} 失败：{e}")))?;
        if payload.is_empty() || payload.len() > 16 * 1024 * 1024 {
            return Err(Error::invalid_input(format!(
                "{label} 文件大小异常：{}",
                payload.len()
            )));
        }
        let filename = Path::new(path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file.bin")
            .to_string();
        self.log_line(&format!("原生 VIP RAW：发送 {filename}（{} 字节）", payload.len()));
        self.transport.write_all(&payload, 30_000)?;
        let response = self.receive_response(20_000)?;
        self.check_ack(&response, label)
    }

    fn send_initial_vip_partition(&mut self, path: &str) -> Result<()> {
        let payload = std::fs::read(path)
            .map_err(|e| Error::io(format!("打开 Digest 失败：{e}")))?;
        if payload.is_empty() || payload.len() > 16 * 1024 * 1024 {
            return Err(Error::invalid_input(format!(
                "Digest 文件大小异常：{}",
                payload.len()
            )));
        }

        self.log_line("等待 Programmer 请求 VIP Partition Info…");
        let requested_capacity = match self.wait_for_vip_partition_request(800) {
            Ok(capacity) => capacity,
            Err(err) => {
                if self.is_cancelled() {
                    return Err(err);
                }
                // 部分 OPPO programmer 在 verbose 日志排空前启用了短看门狗：
                // 没有显式容量请求时也要在第一个窗口内把 Digest 发出去。
                self.log_line(&format!(
                    "VIP 请求窗口内未见 Partition Info，立即预发送 Digest，避免 Programmer 看门狗复位（{err}）"
                ));
                (36864u64).max(payload.len() as u64)
            }
        };
        if payload.len() as u64 > requested_capacity {
            return Err(Error::invalid_input(format!(
                "Digest 大于 Programmer 缓冲区：{}/{} 字节",
                payload.len(),
                requested_capacity
            )));
        }

        // 请求里的 size 是目标缓冲容量，不是传输大小 —— 请求多少原样发多少
        self.log_line(&format!(
            "原生 VIP RAW：按设备请求发送 {}（{}/{} 字节）",
            Path::new(path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("digest.bin"),
            payload.len(),
            requested_capacity
        ));
        self.transport.write_all(&payload, 30_000)?;
        let response = self.receive_vip_partition_result(20_000)?;
        self.check_ack(&response, "Digest")
    }

    /// 等 VIP 分区请求行（「receiving the partition info of size N」）；超时返回错误。
    fn wait_for_vip_partition_request(&mut self, timeout_ms: u64) -> Result<u64> {
        let started = Instant::now();
        let mut accumulated_xml = 0usize;
        let mut accumulated_messages = 0usize;
        for _ in 0..1024 {
            let remaining = timeout_ms.saturating_sub(started.elapsed().as_millis() as u64);
            if remaining == 0 {
                return Err(Error::timeout("等待 VIP Partition Info 请求超时"));
            }
            let frame = self.transport.read_until(b"</data>", MAX_FRAME_BYTES, remaining)?;
            let current = parse_response(&frame);
            accumulated_xml += current.xml.len() * 2;
            accumulated_messages += current.messages.iter().map(|m| m.chars().count()).sum::<usize>();
            if accumulated_xml > MAX_ACCUMULATED_XML_BYTES
                || accumulated_messages > MAX_ACCUMULATED_MESSAGE_CHARS
            {
                return Err(Error::protocol("Firehose 日志帧累计超限，已中止"));
            }
            self.observe_messages(&current.messages);
            for message in &current.messages {
                if is_benign_firehose_noise(message) {
                    continue;
                }
                self.log_line(&format!("Firehose: {message}"));
            }
            if let Some(capacity) = vip::parse_vip_partition_request_capacity(&current.messages) {
                if capacity > 16 * 1024 * 1024 {
                    return Err(Error::protocol(format!(
                        "VIP Partition Info 容量异常：{capacity}"
                    )));
                }
                return Ok(capacity);
            }
            if current.nak {
                return Err(Error::protocol(format!(
                    "Programmer 在 VIP 请求前返回 NAK：{}",
                    current.joined_messages()
                )));
            }
        }
        Err(Error::protocol("VIP 启动日志帧超过 1024，未发现 Partition Info 请求"))
    }

    /// Digest 发完后等 Programmer 回「partition_num/partition_info_size」解析结果；
    /// 见到即视为接受（与 C++ 一致：匹配到该行就把 ack 置位）。
    fn receive_vip_partition_result(&mut self, timeout_ms: u64) -> Result<FirehoseResponse> {
        let mut merged = FirehoseResponse::default();
        let started = Instant::now();
        let mut accumulated_xml = 0usize;
        let mut accumulated_messages = 0usize;
        for _ in 0..256 {
            let remaining = timeout_ms.saturating_sub(started.elapsed().as_millis() as u64);
            if remaining == 0 {
                return Err(Error::timeout("等待 VIP Partition Info 解析结果超时"));
            }
            let frame = self.transport.read_until(b"</data>", MAX_FRAME_BYTES, remaining)?;
            let current = parse_response(&frame);
            accumulated_xml += current.xml.len() * 2;
            accumulated_messages += current.messages.iter().map(|m| m.chars().count()).sum::<usize>();
            if accumulated_xml > MAX_ACCUMULATED_XML_BYTES
                || accumulated_messages > MAX_ACCUMULATED_MESSAGE_CHARS
            {
                return Err(Error::protocol("Firehose 日志帧累计超限，已中止"));
            }
            self.observe_messages(&current.messages);
            for message in &current.messages {
                if is_benign_firehose_noise(message) {
                    continue;
                }
                self.log_line(&format!("Firehose: {message}"));
            }
            let partition_result = vip::parse_vip_partition_result(&current.messages);
            merged.xml.push_str(&current.xml);
            merged.messages.extend(current.messages);
            merged.ack |= current.ack;
            merged.nak |= current.nak;
            if let Some((partitions, size)) = partition_result {
                merged.ack = true;
                self.log_line(&format!(
                    "VIP Partition Info 已接收：{partitions} 个分区，记录 {size} 字节"
                ));
                return Ok(merged);
            }
            if current.ack || current.nak {
                return Ok(merged);
            }
        }
        Err(Error::protocol("VIP Partition Info 响应帧超过 256"))
    }

    // ------------------------------------------------------------ RAW 读写

    /// 校验 RAW 读范围；返回总字节数。此函数**不设大小上限**——文件回读可以任意大。
    fn raw_read_total_bytes(
        start_sector: u64,
        sector_count: u64,
        sector_size: u32,
    ) -> Result<u64> {
        if sector_count == 0 || sector_size == 0 {
            return Err(Error::invalid_input("读取目标的扇区数或扇区大小为 0"));
        }
        let total_bytes = sector_count
            .checked_mul(sector_size as u64)
            .ok_or_else(|| Error::invalid_input("读取范围溢出"))?;
        if start_sector.checked_add(sector_count).is_none() {
            return Err(Error::invalid_input("读取范围溢出"));
        }
        Ok(total_bytes)
    }

    /// RAW 流式回读：**不限制分区大小，也不把整个分区放进内存**。
    ///
    /// 与 [`read_to_byte_array`](Self::read_to_byte_array) 使用同一套 RAW 协议和
    /// 1 MiB 分片节奏，但每片直接 `write_all` 给调用方的 writer（通常是备份文件）。
    /// 内存占用固定为单块 `min(MaxPayload, 1 MiB)`，大小只受 u64 寻址与磁盘空间限制。
    ///
    /// 协议顺序：进入 RAW → `<read>` → 连续接收全部字节并落盘 → 等最终 ACK。
    /// 写盘失败会立刻返回 `ErrorKind::Io`；调用方负责清理未完成的临时文件。
    pub fn read_to_writer<W: Write + ?Sized>(
        &mut self,
        writer: &mut W,
        start_sector: u64,
        sector_count: u64,
        lun: u32,
        sector_size: u32,
        _label: &str,
        _filename: &str,
    ) -> Result<u64> {
        let total_bytes = Self::raw_read_total_bytes(start_sector, sector_count, sector_size)?;
        if self.is_cancelled() {
            return Err(Error::cancelled());
        }
        let label = _label;
        let filename = _filename;
        let vip_mode = self.oplus_vip;
        let direct_gpt_read = label.trim().is_empty() && start_sector <= 33;
        let identities = if vip_mode {
            vip::vip_identity_strategies(&self.vip_signed_filenames, label, filename, lun, direct_gpt_read)
        } else {
            vec![VipIdentity::default()]
        };
        let size_kb = format!("{:.1}", total_bytes as f64 / 1024.0);
        self.enter_raw_mode(
            RawOperation::Read,
            &identities,
            |identity| {
                if vip_mode {
                    vip::vip_attributes(identity, &format!(" size_in_KB=\"{size_kb}\" sparse=\"false\""))
                } else {
                    String::new()
                }
            },
            |attributes| {
                xml_envelope(&format!(
                    "<read SECTOR_SIZE_IN_BYTES=\"{sector_size}\" num_partition_sectors=\"{sector_count}\" \
                     start_sector=\"{start_sector}\" physical_partition_number=\"{lun}\"{attributes} />"
                ))
            },
        )?;

        // 固定一块 1 MiB 缓冲：不能按分区大小分配，否则 1 GiB/1 TiB 备份仍会 OOM。
        let chunk_cap = self.maximum_payload.min(READ_CHUNK_CAP).max(1) as usize;
        let mut block = vec![0u8; chunk_cap];
        let mut completed = 0u64;
        let started = Instant::now();
        while completed < total_bytes {
            if self.is_cancelled() {
                return Err(Error::cancelled());
            }
            let request = (total_bytes - completed).min(chunk_cap as u64) as usize;
            // 传输层保证整块读满；返回的 got 只用于兼容可能的部分读实现。
            let got = self.transport.read_into(&mut block[..request], 30_000)?;
            if got == 0 {
                return Err(Error::timeout("读取设备数据超时（未收到任何字节）"));
            }
            if got > request {
                return Err(Error::protocol("读取设备数据异常：返回字节数超过请求长度"));
            }
            writer
                .write_all(&block[..got])
                .map_err(|e| Error::io(format!("写入回读文件失败：{e}")))?;
            completed += got as u64;
            self.progress(completed, total_bytes);
        }
        self.log_line(&format!(
            "RAW 读取完，{} 字节，{}",
            total_bytes,
            throughput_text(total_bytes, started.elapsed().as_millis() as u64)
        ));
        let response = self.receive_response(15_000)?;
        self.check_ack(&response, "完成读取")?;
        Ok(total_bytes)
    }

    /// RAW 读 LUN 字节到内存（C++ `readToByteArray`）。
    ///
    /// 仅用于 GPT、单扇区校验等小块内存读取，保留 256 MiB 内存保护；
    /// 用户可见的完整分区**备份/回读**请用 [`read_to_writer`](Self::read_to_writer)，
    /// 那条路径没有分区大小上限。
    pub fn read_to_byte_array(
        &mut self,
        start_sector: u64,
        sector_count: u64,
        lun: u32,
        sector_size: u32,
        _label: &str,
        _filename: &str,
    ) -> Result<Vec<u8>> {
        let total_bytes = Self::raw_read_total_bytes(start_sector, sector_count, sector_size)?;
        if sector_count > 1024 * 1024 {
            return Err(Error::invalid_input("读取目标过大（内存读取上限 1 Mi 扇区）"));
        }
        // 扇区数有上限但扇区大小没有 —— 必须按总字节再设一道上限，防畸形参数 OOM。
        const MAX_RAW_READ_BYTES: u64 = 256 * 1024 * 1024;
        if total_bytes > MAX_RAW_READ_BYTES {
            return Err(Error::invalid_input(format!(
                "读取目标过大（{total_bytes} 字节，内存读取上限 {} MiB）",
                MAX_RAW_READ_BYTES / (1024 * 1024)
            )));
        }
        let mut output = Vec::with_capacity(total_bytes as usize);
        self.read_to_writer(
            &mut output,
            start_sector,
            sector_count,
            lun,
            sector_size,
            _label,
            _filename,
        )?;
        Ok(output)
    }

    /// RAW 写（C++ `program`）。镜像尾片不足一个 payload 时补零（复用缓冲必须显式清）。
    pub fn program(
        &mut self,
        input: &mut dyn std::io::Read,
        input_size: u64,
        start_sector: u64,
        maximum_sectors: u64,
        lun: u32,
        sector_size: u32,
        _label: &str,
        _filename: &str,
    ) -> Result<()> {
        if input_size == 0 || sector_size == 0 || maximum_sectors == 0 {
            return Err(Error::invalid_input(
                "程序目标参数非法（空输入/零扇区大小/最大扇区数为 0）",
            ));
        }
        let sectors = input_size.div_ceil(sector_size as u64);
        if sectors > maximum_sectors {
            return Err(Error::invalid_input(format!(
                "镜像需要 {sectors} 个扇区，目标分区最大扇区数 {maximum_sectors} 不满足"
            )));
        }
        if start_sector.checked_add(sectors).is_none() {
            return Err(Error::invalid_input("写范围溢出"));
        }
        if self.is_cancelled() {
            return Err(Error::cancelled());
        }
        let label = _label;
        let filename = _filename;
        let vip_mode = self.oplus_vip;
        let identities = if vip_mode {
            // OPPO 原生 gpt-backup 模式用 LUN 本地 BackupGPT 身份优先；
            // 签名元数据身份作为其他 programmer 的兼容回退。
            let mut ids = vec![VipIdentity {
                label: "BackupGPT".to_string(),
                filename: format!("gpt_backup{lun}.bin"),
            }];
            for identity in vip::vip_identity_strategies(&self.vip_signed_filenames, label, filename, lun, false) {
                vip::append_vip_identity(&mut ids, &identity.label, &identity.filename);
            }
            ids
        } else {
            vec![VipIdentity::default()]
        };
        self.enter_raw_mode(
            RawOperation::Program,
            &identities,
            |identity| {
                if vip_mode {
                    vip::vip_attributes(identity, " sparse=\"false\"")
                } else {
                    String::new()
                }
            },
            |attributes| {
                xml_envelope(&format!(
                    "<program SECTOR_SIZE_IN_BYTES=\"{sector_size}\" num_partition_sectors=\"{sectors}\" \
                     start_sector=\"{start_sector}\" physical_partition_number=\"{lun}\"{attributes} />"
                ))
            },
        )?;

        let transfer_bytes = sectors * sector_size as u64;
        let mut completed = 0u64;
        // 复用同一块缓冲写所有分片：原来每个分区重新分配一次（最大 16 MiB）。
        // 分区多时（60+ 个）这部分分配+清零占了可观的启动时间。
        let mut block = vec![0u8; self.maximum_payload as usize];
        let throughput = Instant::now();
        let mut progress_clock = Instant::now() - Duration::from_millis(200);
        while completed < transfer_bytes {
            if self.is_cancelled() {
                return Err(Error::cancelled());
            }
            let request = self.maximum_payload.min(transfer_bytes - completed) as usize;
            let source_remaining = input_size.saturating_sub(completed);
            let source_request = request.min(source_remaining as usize);
            if source_request > 0 {
                input
                    .read_exact(&mut block[..source_request])
                    .map_err(|e| Error::io(format!("读取镜像失败：{e}")))?;
            }
            if source_request < request {
                block[source_request..request].fill(0);
            }
            // 超时按块长伸缩：上限 115200(≈11.5 KB/s) 级保守口径，1 MiB 块给 ~92s
            let block_timeout = 15_000 + (request as u64 * 1000) / 11_520;
            self.transport.write_all(&block[..request], block_timeout)?;
            completed += request as u64;
            let now = Instant::now();
            if completed >= transfer_bytes || now.duration_since(progress_clock) >= Duration::from_millis(100) {
                self.progress(completed.min(input_size), input_size);
                progress_clock = now;
            }
        }
        self.progress(input_size, input_size);
        self.log_line(&format!(
            "RAW 写完成，{} 字节，{}，分片 {} KiB × {} 次",
            transfer_bytes,
            throughput_text(transfer_bytes, throughput.elapsed().as_millis() as u64),
            self.maximum_payload / 1024,
            transfer_bytes.div_ceil(self.maximum_payload)
        ));
        let response = self.receive_response(15_000)?;
        self.check_ack(&response, "完成写入")
    }

    /// `<erase>`：分片下发（2 GiB/片）+ 擦除前后多点哨兵回读校验。
    /// 「假擦除」（loader 回 ACK 但数据仍在）通过哨兵对比识别：
    ///   Ok(Verified)   → 全部哨兵变化或清零
    ///   Ok(Unverified) → 哨兵基线缺失 / 回读失败，未能验证
    ///   Err(Protocol)  → 命令层失败，或哨兵证明数据仍在（假擦除 / NotLanded）
    pub fn erase(
        &mut self,
        start_sector: u64,
        sector_count: u64,
        lun: u32,
        sector_size: u32,
        label: &str,
        filename: &str,
    ) -> Result<EraseOutcome> {
        if sector_count == 0 || sector_size == 0 {
            return Err(Error::invalid_input("擦除范围无效"));
        }
        if start_sector.checked_add(sector_count).is_none()
            || sector_count > u64::MAX / sector_size as u64
        {
            return Err(Error::invalid_input("擦除范围溢出"));
        }
        if self.is_cancelled() {
            return Err(Error::cancelled());
        }
        let sector_size_u64 = sector_size as u64;
        let total_bytes = sector_count * sector_size_u64;
        self.log_line(&format!(
            "开始擦除 LUN {lun} 起始扇区 {start_sector} 共 {sector_count} 个扇区（SECTOR_SIZE_IN_BYTES {sector_size}，{}）",
            human_bytes(total_bytes)
        ));

        let slice_sectors = (ERASE_SLICE_BYTES / sector_size_u64).max(1);
        let slice_count = sector_count.div_ceil(slice_sectors);
        if slice_count > 1 {
            self.log_line(&format!(
                "擦除范围将分 {slice_count} 片执行（每片 ≤ {}），逐片哨兵校验",
                human_bytes(ERASE_SLICE_BYTES)
            ));
        }

        let vip_mode = self.oplus_vip;
        let identities = if vip_mode {
            // OPPO fh_loader 的 erase 只带 label、不带 filename（与 read/program 不同）
            let mut ids = vec![VipIdentity {
                label: vip::firehose_token(label, "partition"),
                filename: String::new(),
            }];
            for identity in vip::vip_identity_strategies(&self.vip_signed_filenames, label, filename, lun, false) {
                vip::append_vip_identity(&mut ids, &identity.label, &identity.filename);
            }
            ids
        } else {
            vec![VipIdentity::default()]
        };

        let mut last_reject = String::new();
        for (identity_index, identity) in identities.iter().enumerate() {
            let attributes = if vip_mode {
                vip::vip_attributes(identity, "")
            } else {
                String::new()
            };
            if vip_mode {
                if identity.label.is_empty() {
                    self.log_line("VIP ERASE：尝试无标签身份");
                } else if identity.filename.is_empty() {
                    self.log_line(&format!("VIP ERASE：label={}，无 filename", identity.label));
                } else {
                    self.log_line(&format!(
                        "VIP ERASE：label={}，filename={}",
                        identity.label, identity.filename
                    ));
                }
            }
            let command_for = |slice_start: u64, slice_len: u64| {
                xml_envelope(&format!(
                    "<erase SECTOR_SIZE_IN_BYTES=\"{sector_size}\" num_partition_sectors=\"{slice_len}\" \
                     start_sector=\"{slice_start}\" physical_partition_number=\"{lun}\"{attributes} />"
                ))
            };

            let mut unverified = false;
            let mut identity_rejected = false;
            let mut done_sectors = 0u64;
            for slice in 0..slice_count {
                if self.is_cancelled() {
                    return Err(Error::cancelled());
                }
                let slice_start = start_sector + done_sectors;
                let slice_len = slice_sectors.min(sector_count - done_sectors);
                let slice_end = slice_start + slice_len - 1;

                // 多点哨兵：片首/1/4/1/2/3/4/片尾，扇区号去重（小分片自动退化为首尾两点）
                let mut sentinel_sectors = vec![slice_start, slice_end];
                if slice_len >= 4 {
                    sentinel_sectors.push(slice_start + slice_len / 4);
                    sentinel_sectors.push(slice_start + slice_len / 2);
                    sentinel_sectors.push(slice_start + (slice_len * 3) / 4);
                }
                sentinel_sectors.sort_unstable();
                sentinel_sectors.dedup();

                // 哨兵回读不是用户可见的擦除工作量：暂停进度回调，读完再恢复
                let saved_progress = self.progress.take();
                let mut sentinels: Vec<Option<Vec<u8>>> = Vec::with_capacity(sentinel_sectors.len());
                let mut sentinel_error = String::new();
                for &sector in &sentinel_sectors {
                    if self.is_cancelled() {
                        self.progress = saved_progress;
                        return Err(Error::cancelled());
                    }
                    match self.read_to_byte_array(sector, 1, lun, sector_size, label, filename) {
                        Ok(bytes) => sentinels.push(Some(bytes)),
                        Err(err) => {
                            sentinel_error = err.to_string();
                            sentinels.push(None);
                        }
                    }
                }
                self.progress = saved_progress;

                let missing_baselines = sentinels.iter().filter(|s| s.is_none()).count();
                if missing_baselines > 0 {
                    self.log_line(&format!(
                        "擦除前第 {}/{} 片有 {missing_baselines}/{} 个哨兵基线读取失败，该片结果只能部分确认：{sentinel_error}",
                        slice + 1,
                        slice_count,
                        sentinels.len()
                    ));
                }

                let command = command_for(slice_start, slice_len);
                let response = self.transact(&command, 30_000)?;
                if !response.ack || response.nak {
                    last_reject = response.joined_messages();
                    if slice_count > 1 {
                        self.log_line(&format!(
                            "擦除第 {}/{} 片被设备拒绝：{last_reject}",
                            slice + 1,
                            slice_count
                        ));
                    }
                    identity_rejected = true;
                    break;
                }

                if self.is_cancelled() {
                    return Err(Error::cancelled());
                }
                let mut verified_sentinels = 0u32;
                for (index, sentinel) in sentinels.iter().enumerate() {
                    let Some(before) = sentinel else {
                        unverified = true;
                        continue;
                    };
                    let sector = sentinel_sectors[index];
                    let mut read_failure = String::new();
                    match self.probe_sentinel(sector, before, lun, sector_size, label, filename, &mut read_failure) {
                        Sentinel::Unchanged => {
                            let message = format!(
                                "擦除未生效：loader 回 ACK，但扇区 {sector} 的内容与擦除前逐字节一致（LUN {lun}，本片 start_sector {slice_start}，{slice_len} 扇区{}）。设备很可能只擦了一部分，请勿把该分区当成已清空。",
                                if slice_count > 1 { format!("，第 {}/{} 片", slice + 1, slice_count) } else { String::new() }
                            );
                            self.log_line(&format!(
                                "⚠ 擦除回读校验未通过：LUN {lun} 扇区 {sector} 内容未变化"
                            ));
                            return Err(Error::protocol(message));
                        }
                        Sentinel::Unreadable => {
                            // 基线有但回读失败/基线全零（无证明力）：只标记「未能确认」，不判失败
                            unverified = true;
                            self.log_line(&format!(
                                "擦除结果未校验：扇区 {sector}：{read_failure}"
                            ));
                        }
                        Sentinel::Changed => {
                            verified_sentinels += 1;
                        }
                    }
                }
                if verified_sentinels > 0 {
                    self.log_line(&format!(
                        "擦除回读校验通过：本片 {verified_sentinels}/{} 个哨兵内容已变化或被清零",
                        sentinels.len()
                    ));
                }

                done_sectors += slice_len;
                self.progress(done_sectors * sector_size_u64, total_bytes);
            }

            if identity_rejected {
                if vip_mode && identity_index + 1 < identities.len() {
                    self.log_line("VIP ERASE：当前身份未通过，继续尝试");
                }
                continue;
            }
            return Ok(if unverified {
                EraseOutcome::Unverified
            } else {
                EraseOutcome::Verified
            });
        }
        Err(Error::protocol(format!("擦除分区失败：{last_reject}")))
    }

    /// 擦除后哨兵回读：两次尝试（第二次前等待 UFS UNMAP 落地窗口，80..=500ms）。
    /// 返回 Changed（有内容变化或清零）/ Unchanged（两读都等于基线）/ Unreadable（无证明力）。
    fn probe_sentinel(
        &mut self,
        sector: u64,
        before: &[u8],
        lun: u32,
        sector_size: u32,
        label: &str,
        filename: &str,
        read_failure: &mut String,
    ) -> Sentinel {
        let mut read_ok = false;
        let wait_ms = self.erase_sentinel_wait_ms.clamp(80, 500);
        for attempt in 0..2 {
            if self.is_cancelled() {
                return Sentinel::Unreadable;
            }
            if attempt > 0 {
                std::thread::sleep(std::time::Duration::from_millis(wait_ms));
            }
            match self.read_to_byte_array(sector, 1, lun, sector_size, label, filename) {
                Ok(after) => {
                    if after.is_empty() {
                        continue;
                    }
                    read_ok = true;
                    if is_all_zero(before) {
                        *read_failure = "哨兵扇区擦除前即为全零，无法据此确认擦除".to_string();
                        return Sentinel::Unreadable;
                    }
                    if after != before || is_all_zero(&after) {
                        return Sentinel::Changed;
                    }
                    // after == before：本次尝试不下结论，UNMAP 可能是异步的
                }
                Err(err) => {
                    *read_failure = err.to_string();
                    continue;
                }
            }
        }
        if !read_ok {
            return Sentinel::Unreadable;
        }
        if before.is_empty() {
            return Sentinel::Unreadable;
        }
        Sentinel::Unchanged
    }

    /// GPT Patch（`<patch>`）：`value` 为十六进制字符串（含 0x 前缀由调用方给）。
    pub fn patch(
        &mut self,
        sector_size: u32,
        byte_offset: u64,
        lun: u32,
        size_in_bytes: u64,
        start_sector: &str,
        value: &str,
    ) -> Result<()> {
        if sector_size == 0 || size_in_bytes == 0 || start_sector.is_empty() || value.is_empty() {
            return Err(Error::invalid_input("Patch 参数非法"));
        }
        let command = xml_envelope(&format!(
            "<patch SECTOR_SIZE_IN_BYTES=\"{sector_size}\" byte_offset=\"{byte_offset}\" \
             physical_partition_number=\"{lun}\" size_in_bytes=\"{size_in_bytes}\" \
             start_sector=\"{start_sector}\" value=\"{value}\" />"
        ));
        let response = self.transact(&command, 30_000)?;
        self.check_ack(&response, "应用 GPT Patch")
    }

    /// GPT 修复（主备同步 + CRC）：对应 C++ `FirehoseClient::fixGpt`。
    /// `lun=None` 时依次尝试 lun=all 的多种写法，再按 LUN 逐个尝试；
    /// `Ok(false)` 表示本 Firehose 不支持（分区数据已写入，非致命错误）。
    pub fn fix_gpt(&mut self, lun: Option<u32>, grow_last_partition: Option<bool>) -> Result<bool> {
        let tries: Vec<String> = match lun {
            Some(lun) => vec![format!(
                "<fixgpt lun=\"{lun}\" grow_last_partition=\"{}\" />",
                if grow_last_partition.unwrap_or(false) { 1 } else { 0 }
            )],
            None => vec![
                "<fixgpt lun=\"all\" grow_last_partition=\"1\" />".to_string(),
                "<fixgpt lun=\"all\" grow_last_partition=\"0\" />".to_string(),
                "<fixgpt lun=\"all\" />".to_string(),
                "<fixgpt />".to_string(),
            ],
        };
        for tag in &tries {
            if self.is_cancelled() {
                return Err(Error::cancelled());
            }
            // 上一次尝试的迟到 ACK 会被误当成本次结果，先排空。
            self.transport.clear();
            let response = match self.transact(&xml_envelope(tag), 30_000) {
                Ok(response) => response,
                Err(_) => continue,
            };
            if self.check_ack(&response, "修复 GPT").is_ok() {
                self.log_line(&format!("GPT 修复成功：{tag}"));
                return Ok(true);
            }
            self.log_line(&format!("fixgpt 尝试失败：{tag}"));
        }
        if lun.is_none() {
            // lun=all 全失败时退化为逐 LUN 修复（UFS 6 个）。
            for index in 0..6u32 {
                for tag in [
                    format!("<fixgpt lun=\"{index}\" />"),
                    format!("<fixgpt lun=\"{index}\" grow_last_partition=\"0\" />"),
                    format!("<fixgpt lun=\"{index}\" grow_last_partition=\"1\" />"),
                ] {
                    if self.is_cancelled() {
                        return Err(Error::cancelled());
                    }
                    self.transport.clear();
                    let response = match self.transact(&xml_envelope(&tag), 30_000) {
                        Ok(response) => response,
                        Err(_) => continue,
                    };
                    if self.check_ack(&response, "修复 GPT").is_ok() {
                        self.log_line(&format!("GPT 修复成功：{tag}"));
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }

    pub fn set_bootable_storage_drive(&mut self, value: u32) -> Result<()> {
        let response = self.transact(
            &xml_envelope(&format!("<setbootablestoragedrive value=\"{value}\" />")),
            30_000,
        )?;
        self.check_ack(&response, "设置可启动存储盘")
    }

    /// `<power>`：fire-and-close —— 设备常在接受命令后立刻拆 USB，ACK 可能到不了主机。
    /// `Ok(true)` = 设备已确认；`Ok(false)` = 已提交但未确认（调用方不要当「设备一定会重启」）。
    pub fn reboot(&mut self, to_edl: bool) -> Result<bool> {
        let value = if to_edl { "reset_to_edl" } else { "reset" };
        let attributes = if to_edl {
            format!("value=\"{value}\" verbose=\"0\" DelayInSeconds=\"1\"")
        } else {
            format!("value=\"{value}\" verbose=\"0\"")
        };
        let command = xml_envelope(&format!("<power {attributes} />"));
        self.log_line(&format!("发送 Firehose 重启命令：power {value}"));
        self.transport.write_all(command.as_bytes(), 3_000)?;
        match self.receive_response(if to_edl { 2_500 } else { 1_500 }) {
            Ok(response) => {
                if response.nak {
                    return Err(Error::protocol("Firehose Power 命令 NAK"));
                }
                Ok(response.ack)
            }
            Err(err) => {
                // 未收到 ACK 按「已提交、未确认」处理（与 C++ 一致），不视为失败
                self.log_line(&format!(
                    "Firehose Power 命令已提交，设备未按时返回 ACK（{err}）——按已提交处理"
                ));
                Ok(false)
            }
        }
    }

    // ------------------------------------------------------------- 身份观测

    fn observe_messages(&mut self, messages: &[String]) {
        for message in messages {
            if self.observed_messages.len() < 4096 {
                self.observed_messages.push(message.clone());
            }
            let (serial, chip_id) = chip::parse_chip_serial_and_id(message);
            if let Some(serial) = serial {
                self.detected_serial = serial;
            } else if self.detected_serial.is_empty() {
                if let Some(serial) = chip::parse_serial_only(message) {
                    self.detected_serial = serial;
                }
            }
            if let Some(chip_id) = chip_id {
                if u64::from_str_radix(&chip_id, 16).map(|v| v != 0).unwrap_or(false) {
                    self.detected_chip_id = chip_id;
                }
            }
            if let Some(line) = chip::parse_storage_vendor_line(message) {
                self.detected_storage_type = line.storage_type;
                if let Some(vendor) = line.vendor {
                    self.detected_storage_vendor = vendor;
                }
            }
            if let Some(name) = chip::normalize_qualcomm_chip_name(message) {
                self.detected_model = name;
            } else if self.detected_model.is_empty() {
                if let Some(msm) = chip::parse_msm_id(message) {
                    self.detected_model = msm;
                }
            }

            // storage_info JSON（loader 以 `INFO: … {json}` 或裸 JSON 吐出）
            let Some(json_start) = message.find('{') else { continue };
            let Some(json_end) = message.rfind('}') else { continue };
            let Ok(document) =
                serde_json::from_str::<serde_json::Value>(&message[json_start..=json_end])
            else {
                continue;
            };
            let Some(storage) = document.get("storage_info").and_then(|v| v.as_object()) else {
                continue;
            };
            if let Some(mem_type) = storage.get("mem_type").and_then(|v| v.as_str()) {
                let cleaned = mem_type.trim().to_uppercase();
                if !cleaned.is_empty() {
                    self.detected_storage_type = cleaned;
                }
            }
            if let Some(product) = storage.get("prod_name").and_then(|v| v.as_str()) {
                let cleaned = product.trim().to_string();
                if !cleaned.is_empty() {
                    self.detected_storage_product = cleaned;
                }
            }
            let total_blocks = storage
                .get("total_blocks")
                .and_then(as_u64_loose);
            let block_size = storage
                .get("block_size")
                .and_then(as_u64_loose);
            // 设备级容量只认 LUN0 探测期（query_lun <= 0）；逐 LUN 探测不得覆盖设备级显示
            if let (Some(blocks), Some(bs)) = (total_blocks, block_size) {
                if blocks > 0 && bs > 0 && self.storage_info_query_lun <= 0 {
                    if let Some(bytes) = blocks.checked_mul(bs) {
                        self.detected_storage_bytes = bytes;
                    }
                }
            }
            for (lun, bytes) in parse_lun_sizes(storage, self.storage_info_query_lun) {
                self.lun_storage_bytes.insert(lun, bytes);
            }
        }
    }

    /// 把观测到的存储/芯片线索汇总进 DeviceInfo（Firehose 日志是身份字段的主要来源之一）。
    pub fn enrich_device_info(&self, info: &mut DeviceInfo) {
        if !self.detected_model.is_empty() {
            info.model = chip::qualcomm_chip_display_name(&self.detected_model);
        }
        // 芯片序列号（INFO: … chip serial num (0x…)）是 CPUID / chip-info 的来源；
        // 以前只拼进 hwid，`info.serial` 一直是空串（chip-info 的 chipSerial 恒空）。
        if info.serial.is_empty() && !self.detected_serial.is_empty() {
            info.serial = self.detected_serial.clone();
        }
        if info.hwid.is_empty() {
            info.hwid = if !self.detected_chip_id.is_empty() {
                format!("{}{}", self.detected_chip_id, self.detected_serial)
            } else {
                self.detected_serial.clone()
            };
        }
        if !self.detected_storage_type.is_empty() {
            info.storage = self.detected_storage_type.clone();
        }
        info.storage_product = self.detected_storage_product.clone();
        info.storage_vendor = self.detected_storage_vendor.clone();
        info.storage_bytes = self.detected_storage_bytes;
    }
}

/// JSON 数值宽松解析：数字 / "123" 字符串（尾点容忍）。
fn as_u64_loose(value: &serde_json::Value) -> Option<u64> {
    match value {
        serde_json::Value::Number(n) => n.as_u64().or_else(|| {
            n.as_f64().and_then(|f| {
                if f > 0.0 && f <= 9.0e15 && f.fract() == 0.0 {
                    Some(f as u64)
                } else {
                    None
                }
            })
        }),
        serde_json::Value::String(s) => {
            let mut text = s.trim();
            while let Some(stripped) = text.strip_suffix('.') {
                text = stripped;
            }
            text.parse::<u64>().ok()
        }
        _ => None,
    }
}
