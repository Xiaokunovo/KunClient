//! Sahara 协议客户端 —— 移植自 `src/cpp/protocol/Sahara.cpp`（产品线实测验证过的规格）。
//!
//! 覆盖：Hello 等待（含重同步/唤醒状态机）、Hello Response（命令模式保留字 1..6）、
//! 命令模式设备信息查询（ChipIdV3 / MSM HW ID / PK Hash / SBL）、Programmer 分块上传
//! （2 MiB）+ READ_DATA/READ_DATA_64 乱序读取兼容与请求失控保护（[`SaharaTransferGuard`]）。
//!
//! 未移植：无。本文件即 C++ 版全功能对应；OPPO VIP 相关的 Programmer 回退尝试在上层
//! `kun-app` 编排（与 C++ 一致，协议层不感知 VIP）。

use std::fmt::Write as _;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use kun_core::bytes::{push_le_u32, read_le_u32, read_le_u64};
use kun_core::{DeviceInfo, Error, Result};

use crate::chip;
use crate::transport::Transport;
use crate::{Callbacks, LogCallback, ProgressCallback};

/// END_TRANSFER 非 0 时的统一报错：带上设备芯片 / 当前引导文件，并附可执行的下一步建议。
/// 真机日志（2026-12-26，联想 Y700-3 / SM8650）：设备已识别为 `OEM 0x0040 002280E1`，
/// 但用户选的是 8e5 包里的 `prog_firehose_ddr.elf`，BootROM 回 `0x29`。旧错误只说
/// `UNKNOWN_STATUS`，用户不知道该换引导；这里把原因和该换哪个包说清楚。
fn end_transfer_error(
    status: u32,
    device_info: &DeviceInfo,
    programmer_label: &str,
    multi_image: bool,
) -> String {
    let chip = if !device_info.model.trim().is_empty() {
        device_info.model.trim()
    } else {
        device_info.msm_id.trim()
    };
    let chip_text = if chip.is_empty() { "未识别" } else { chip };
    let head = if multi_image {
        format!("Sahara 多镜像传输失败，状态：{status} / 0x{status:02x} {}", chip::sahara_status_text(status))
    } else {
        format!("Programmer 传输失败，Sahara 状态：{status} / 0x{status:02x} {}", chip::sahara_status_text(status))
    };
    format!(
        "{head}（设备：{chip_text}；当前引导：{programmer_label}）。{}",
        chip::sahara_status_hint(status)
    )
}

pub const SAHARA_HELLO: u32 = 0x01;
pub const SAHARA_HELLO_RESPONSE: u32 = 0x02;
pub const SAHARA_READ_DATA: u32 = 0x03;
pub const SAHARA_END_TRANSFER: u32 = 0x04;
pub const SAHARA_DONE: u32 = 0x05;
pub const SAHARA_DONE_RESPONSE: u32 = 0x06;
pub const SAHARA_COMMAND_READY: u32 = 0x0b;
pub const SAHARA_SWITCH_MODE: u32 = 0x0c;
pub const SAHARA_EXECUTE_REQUEST: u32 = 0x0d;
pub const SAHARA_EXECUTE_RESPONSE: u32 = 0x0e;
pub const SAHARA_EXECUTE_DATA: u32 = 0x0f;
pub const SAHARA_READ_DATA_64: u32 = 0x12;
pub const SAHARA_RESET_STATE_MACHINE: u32 = 0x13;

pub const CMD_SERIAL_NUMBER_READ: u32 = 0x01;
pub const CMD_MSM_HARDWARE_ID_READ: u32 = 0x02;
pub const CMD_OEM_PK_HASH_READ: u32 = 0x03;
pub const CMD_SBL_SOFTWARE_VERSION_READ: u32 = 0x07;
pub const CMD_CHIP_ID_V3_READ: u32 = 0x0a;

const MAX_PACKET_LENGTH: usize = 1024 * 1024;
const HELLO_MAX_LENGTH: u32 = 4096;
const HELLO_MIN_LENGTH: u32 = 48;
const HELLO_RESYNC_SKIP_CAP: usize = 64 * 1024;

/// 多镜像分阶段引导：设备在 `DONE_RESPONSE` 里告知还有镜像待发送后，等它执行完
/// 刚收到的前置镜像、重新发 Hello 的窗口。不是主机侧能催的；给 10s（与 qdl 读超时
/// 一致），等不到说明引导未完整建立，必须报错而不是当成已进入 Firehose。
const NEXT_STAGE_HELLO_WAIT_MS: u64 = 10_000;

/// 多镜像 `SAHARA_DONE_RESPONSE`（12 字节）payload 里的状态字段：
/// `0` = 设备还有镜像待发送（回到 Hello 状态进入下一轮），`1` = 全部镜像发送完成。
/// 口径与高通 QSaharaServer / linux-msm qdl 的 `DoneResp.status` 一致。
const DONE_RESP_STATUS_PENDING: u32 = 0;
const DONE_RESP_STATUS_COMPLETE: u32 = 1;
/// 带 status 字段的 `DONE_RESPONSE` 总长度：8 字节包头 + 4 字节 status。
const DONE_RESP_WITH_STATUS_LEN: usize = 12;

/// Sahara READ_DATA 请求流保护。
///
/// 设备发来的 READ_DATA **不保证 offset 单调递增**：欧加 VIP 的 `.melf` 是多 ELF 容器
/// （多个 ELF 镜像 + 文件尾部的签名哈希表），真机 BootROM 会按段表乱序读取、回头重读
/// （beta-19.13/19.16 实测：顺序读到 offset=186488 后跳到尾部读哈希条目，再回头读下一段）。
/// 官方 QSaharaServer 同样不限制顺序，只是按设备给的 offset 定位文件并原样回发。
///
/// 这里只防「失控/恶意的 BootROM 无限索要数据」：按镜像大小给足重读余量（16×，至少
/// 64 MiB）并限制请求次数；正常传输（含乱序/重复读）远远碰不到，超限才中止。
#[derive(Debug)]
pub struct SaharaTransferGuard {
    requests: u64,
    requested_bytes: u64,
    max_requests: u64,
    max_bytes: u64,
    max_end: u64,
}

impl Default for SaharaTransferGuard {
    fn default() -> Self {
        Self::with_limits(Self::MAX_REQUESTS, Self::MIN_BUDGET_BYTES)
    }
}

impl SaharaTransferGuard {
    /// 单次传输允许的最大 READ_DATA 请求数。
    pub const MAX_REQUESTS: u64 = 65_536;
    /// 重读预算下限：小镜像也允许至少 64 MiB 的累计回发。
    pub const MIN_BUDGET_BYTES: u64 = 64 * 1024 * 1024;
    /// 重读预算 = 镜像大小 × 该倍数（与 [`Self::MIN_BUDGET_BYTES`] 取较大值）。
    pub const BUDGET_FACTOR: u64 = 16;

    /// 按镜像大小建立保护预算。
    pub fn for_image(file_len: u64) -> Self {
        let budget = file_len
            .saturating_mul(Self::BUDGET_FACTOR)
            .max(Self::MIN_BUDGET_BYTES);
        Self::with_limits(Self::MAX_REQUESTS, budget)
    }

    pub fn with_limits(max_requests: u64, max_bytes: u64) -> Self {
        Self {
            requests: 0,
            requested_bytes: 0,
            max_requests,
            max_bytes,
            max_end: 0,
        }
    }

    /// 记录一次设备请求的 `[offset, offset+length)`；`false` = 请求失控（次数/累计字节超限），应中止。
    pub fn accept(&mut self, offset: u64, length: u64) -> bool {
        self.requests = self.requests.saturating_add(1);
        self.requested_bytes = self.requested_bytes.saturating_add(length);
        self.max_end = self.max_end.max(offset.saturating_add(length));
        self.requests <= self.max_requests && self.requested_bytes <= self.max_bytes
    }

    /// 当前请求是否落在已读到的最高位置之前（乱序/回读），仅用于 debug 日志。
    pub fn is_out_of_order(&self, offset: u64) -> bool {
        offset < self.max_end
    }

    pub fn requested_bytes(&self) -> u64 {
        self.requested_bytes
    }

    pub fn max_end(&self) -> u64 {
        self.max_end
    }

    pub fn max_bytes(&self) -> u64 {
        self.max_bytes
    }

    /// 传输总超时：120s 基线 + 每 MiB 2s；上限 10 分钟。
    pub fn total_timeout_ms(bytes: u64) -> u64 {
        let extra = (bytes / (1024 * 1024)) * 2000;
        (120_000 + extra).clamp(120_000, 600_000)
    }
}

pub struct SaharaClient<'a, T: Transport> {
    transport: &'a mut T,
    cancelled: &'a AtomicBool,
    log: LogCallback,
    progress: ProgressCallback,
}

impl<'a, T: Transport> SaharaClient<'a, T> {
    pub fn new(
        transport: &'a mut T,
        cancelled: &'a AtomicBool,
        callbacks: Callbacks,
    ) -> Self {
        Self {
            transport,
            cancelled,
            log: callbacks.log,
            progress: callbacks.progress,
        }
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    fn log_line(&mut self, line: &str) {
        if let Some(log) = self.log.as_ref() {
            log(line);
        }
    }

    fn progress(&mut self, transferred: u64, total: u64) {
        if let Some(progress) = self.progress.as_ref() {
            progress(transferred.min(total), total);
        }
    }

    /// Transmit→Response 的通用命令封装（命令模式）。返回设备返回的数据段。
    pub fn execute_command(&mut self, command_id: u32) -> Result<Vec<u8>> {
        // EXECUTE_REQUEST
        let mut request = Vec::with_capacity(12);
        push_le_u32(&mut request, SAHARA_EXECUTE_REQUEST);
        push_le_u32(&mut request, 12);
        push_le_u32(&mut request, command_id);
        self.transport.write_all(&request, 1500)?;

        let (response_command, response) = self.read_packet(1200)?;
        if response_command != SAHARA_EXECUTE_RESPONSE || response.len() < 16 {
            return Err(Error::protocol(format!(
                "Sahara EXECUTE 0x{command_id:x} 收到异常响应 0x{response_command:x}"
            )));
        }
        let response_id = read_le_u32(&response, 8).expect("len checked");
        let data_length = read_le_u32(&response, 12).expect("len checked") as usize;
        if response_id != command_id || data_length == 0 || data_length > MAX_PACKET_LENGTH {
            return Err(Error::protocol(format!(
                "Sahara EXECUTE 0x{command_id:x} 返回长度异常：{data_length}"
            )));
        }

        let mut data_request = Vec::with_capacity(12);
        push_le_u32(&mut data_request, SAHARA_EXECUTE_DATA);
        push_le_u32(&mut data_request, 12);
        push_le_u32(&mut data_request, command_id);
        self.transport.write_all(&data_request, 1500)?;
        self.transport.read_exactly(data_length, 1800)
    }

    fn read_packet(&mut self, timeout_ms: u64) -> Result<(u32, Vec<u8>)> {
        let header = self.transport.read_exactly(8, timeout_ms)?;
        let command = read_le_u32(&header, 0).expect("len >= 8");
        let length = read_le_u32(&header, 4).expect("len >= 8") as usize;
        if !(8..=MAX_PACKET_LENGTH).contains(&length) {
            return Err(Error::protocol(format!("Sahara 包长度异常：{length}")));
        }
        let mut packet = header;
        if length > 8 {
            packet.extend(self.transport.read_exactly(length - 8, timeout_ms)?);
        }
        Ok((command, packet))
    }

    /// 等待 Sahara Hello（含重同步）：跳过前导垃圾字节，直到看到合法 HELLO 头。
    fn read_hello_packet(&mut self, timeout_ms: u64) -> Result<Vec<u8>> {
        let deadline = Instant::now() + std::time::Duration::from_millis(timeout_ms);
        let mut skipped: usize = 0;
        loop {
            let elapsed = deadline.saturating_duration_since(Instant::now());
            if elapsed.is_zero() {
                return Err(Error::timeout(format!(
                    "等待 Sahara Hello 超时（已跳过 {skipped} 个前导字节）"
                )));
            }
            let remaining = elapsed.as_millis() as u64;
            let Ok(header) = self.transport.peek_exactly(8, remaining) else {
                return Err(Error::timeout(format!(
                    "等待 Sahara Hello 超时（已跳过 {skipped} 个前导字节）"
                )));
            };
            let command = read_le_u32(&header, 0).expect("len >= 8");
            let length = read_le_u32(&header, 4).expect("len >= 8");
            if command == SAHARA_HELLO && (HELLO_MIN_LENGTH..=HELLO_MAX_LENGTH).contains(&length) {
                let packet = self.transport.read_exactly(length as usize, remaining)?;
                if skipped > 0 {
                    self.log_line(&format!("[Sahara][DEBUG] Hello 重同步：跳过 {skipped} 个前导字节"));
                }
                return Ok(packet);
            }
            let _ = self.transport.read_exactly(1, remaining)?;
            skipped += 1;
            if skipped >= HELLO_RESYNC_SKIP_CAP {
                return Err(Error::protocol("Sahara Hello 重同步超过 64 KiB"));
            }
        }
    }

    fn send_hello_response(
        &mut self,
        mode: u32,
        version: u32,
        minimum_version: u32,
    ) -> Result<()> {
        let mut response = Vec::with_capacity(48);
        push_le_u32(&mut response, SAHARA_HELLO_RESPONSE);
        push_le_u32(&mut response, 48);
        push_le_u32(&mut response, version);
        push_le_u32(&mut response, minimum_version);
        push_le_u32(&mut response, 0);
        push_le_u32(&mut response, mode);
        // 命令模式（mode == 3）保留字按高通规范填 1..6：v3 BootROM 对全零会回空 EXECUTE 响应
        for i in 0..6 {
            push_le_u32(&mut response, if mode == 3 { i + 1 } else { 0 });
        }
        self.transport.write_all(&response, 3000)
    }

    fn send_switch_mode(&mut self, mode: u32) -> Result<()> {
        let mut packet = Vec::with_capacity(12);
        push_le_u32(&mut packet, SAHARA_SWITCH_MODE);
        push_le_u32(&mut packet, 12);
        push_le_u32(&mut packet, mode);
        self.transport.write_all(&packet, 3000)
    }

    fn send_reset_state_machine(&mut self) -> Result<()> {
        let mut packet = Vec::with_capacity(8);
        push_le_u32(&mut packet, SAHARA_RESET_STATE_MACHINE);
        push_le_u32(&mut packet, 8);
        self.transport.write_all(&packet, 3000)
    }

    /// 读取设备信息（命令模式）：成功后设备会重新进入映像传输模式并返回新的 Hello。
    /// 返回 `(下一个 Hello 包, 更新后的设备信息)` —— 由调用方决定是否使用。
    pub fn read_device_info(
        &mut self,
        hello: &[u8],
        device_info: &mut DeviceInfo,
    ) -> Result<Vec<u8>> {
        if hello.len() < 48 {
            return Err(Error::protocol("Sahara Hello 或设备信息参数异常"));
        }
        let device_version = read_le_u32(hello, 8).expect("len >= 48");
        let negotiated_version = device_version.clamp(1, 3);
        device_info.sahara_version = device_version.to_string();
        self.log_line(&format!("Sahara 版本 {device_version}，进入命令模式读取设备信息"));

        self.send_hello_response(3, negotiated_version, negotiated_version)?;

        let (command, packet) = self.read_packet(1800)?;
        if command != SAHARA_COMMAND_READY {
            return Err(Error::protocol(format!(
                "Sahara 命令模式期待 CMD_READY，收到 0x{command:x}"
            )));
        }
        let _ = packet;

        // 各命令失败不致命，逐个跳过（与 C++ 行为一致：命令查询尽力而为）
        let query = |client: &mut Self, command_id: u32| -> Vec<u8> {
            match client.execute_command(command_id) {
                Ok(data) => data,
                Err(err) => {
                    client.log_line(&format!("[Sahara][DEBUG] 命令 0x{command_id:x} 跳过：{err}"));
                    Vec::new()
                }
            }
        };

        let serial = query(self, CMD_SERIAL_NUMBER_READ);
        if serial.len() >= 4 {
            device_info.serial = format!("{:08x}", read_le_u32(&serial, 0).expect("len >= 4"));
        }

        let version3 = device_version >= 3;
        let mut oem_id: u32 = 0;
        if version3 {
            let chip = query(self, CMD_CHIP_ID_V3_READ);
            if chip.len() >= 46 {
                let msm_id = read_le_u32(&chip, 36).expect("len >= 46");
                let model_id = u16::from_le_bytes([chip[42], chip[43]]);
                device_info.msm_id = format!("{msm_id:08x}");
                oem_id = u16::from_le_bytes([chip[40], chip[41]]) as u32;
                if oem_id == 0 {
                    oem_id = u16::from_le_bytes([chip[44], chip[45]]) as u32;
                }
                device_info.hwid = format!("{msm_id:08x}{oem_id:04x}{model_id:04x}");
            } else {
                apply_hardware_id(query(self, CMD_MSM_HARDWARE_ID_READ), device_info, &mut oem_id);
            }
        } else {
            apply_hardware_id(query(self, CMD_MSM_HARDWARE_ID_READ), device_info, &mut oem_id);
        }

        if !device_info.msm_id.is_empty() {
            device_info.model = chip::cpu_name(&device_info.msm_id);
        }
        if oem_id != 0 {
            device_info.brand = chip::vendor_name(oem_id);
        }

        let pk_hash = query(self, CMD_OEM_PK_HASH_READ);
        if pk_hash.len() >= 32 {
            device_info.pk_hash = hex_lower(&pk_hash[..32]);
        }
        let sbl = query(self, CMD_SBL_SOFTWARE_VERSION_READ);
        if sbl.len() >= 4 {
            device_info.sbl_version = format!("{:08x}", read_le_u32(&sbl, 0).expect("len >= 4"));
        }

        // Sahara v3：SWITCH_MODE(3=Command) 回到映像传输；老 BootROM 用 ImageTxPending(0)
        self.send_switch_mode(if version3 { 3 } else { 0 })?;
        match self.read_hello_packet(2500) {
            Ok(next_hello) => return Ok(next_hello),
            Err(first_error) => {
                let mut logged = first_error;
                self.send_switch_mode(0)?;
                match self.read_hello_packet(2500) {
                    Ok(next_hello) => return Ok(next_hello),
                    Err(_) => {
                        if logged.message.is_empty() {
                            logged.message = "Sahara 命令模式退出后未收到新的 Hello".to_string();
                        }
                        return Err(logged);
                    }
                }
            }
        }
    }

    /// 等待 Hello；查无则按「唤醒」流程（命令模式 kick + 状态机重置）最多 3 轮。
    fn wait_for_hello(&mut self, timeout_ms: u64) -> Result<Vec<u8>> {
        if let Ok(packet) = self.read_hello_packet(600.min(timeout_ms)) {
            return Ok(packet);
        }
        let mut last_error = Error::timeout("Sahara 状态机唤醒后仍未收到 Hello");
        for attempt in 0..3 {
            if self.is_cancelled() {
                return Err(Error::cancelled());
            }
            self.log_line(&format!(
                "Sahara 唤醒 {}/3：切换命令模式并重置状态机",
                attempt + 1
            ));
            if let Err(err) = self.send_hello_response(3, 2, 1) {
                last_error = err;
                continue;
            }
            std::thread::sleep(std::time::Duration::from_millis(40));
            if let Err(err) = self.send_switch_mode(0) {
                last_error = err;
                continue;
            }
            std::thread::sleep(std::time::Duration::from_millis(40));
            let switch_timeout = if attempt == 0 { 1200 } else { 2200 };
            if let Ok(packet) = self.read_hello_packet(switch_timeout) {
                return Ok(packet);
            }
            if let Err(err) = self.send_reset_state_machine() {
                last_error = err;
                continue;
            }
            std::thread::sleep(std::time::Duration::from_millis(60));
            let reset_timeout = if attempt == 0 { 1200 } else { 2500 };
            match self.read_hello_packet(reset_timeout) {
                Ok(packet) => return Ok(packet),
                Err(err) => last_error = err,
            }
            std::thread::sleep(std::time::Duration::from_millis(if attempt == 0 { 80 } else { 180 }));
        }
        Err(Error::timeout(format!(
            "Sahara 状态机唤醒后仍未收到 Hello：{}",
            last_error.message
        )))
    }

    fn send_programmer_range(
        &mut self,
        file: &mut std::fs::File,
        offset: u64,
        length: u64,
        transferred: &mut u64,
        total_size: u64,
    ) -> Result<()> {
        let file_len = file.metadata().map_err(|e| Error::io(format!("读取 Programmer 元数据失败：{e}")))?.len();
        if offset > file_len || length > file_len - offset {
            return Err(Error::invalid_input(format!(
                "设备请求的 Programmer 范围越界：offset={offset}, length={length}"
            )));
        }
        use std::io::{Read, Seek, SeekFrom};
        file.seek(SeekFrom::Start(offset))
            .map_err(|e| Error::io(format!("定位 Programmer 失败：{e}")))?;

        const CHUNK: u64 = 2 * 1024 * 1024;
        let mut remaining = length;
        let mut buffer = vec![0u8; CHUNK as usize];
        while remaining > 0 {
            if self.is_cancelled() {
                return Err(Error::cancelled());
            }
            let request = remaining.min(CHUNK) as usize;
            file.read_exact(&mut buffer[..request])
                .map_err(|e| Error::io(format!("读取 Programmer 失败：{e}")))?;
            self.transport.write_all(&buffer[..request], 10_000)?;
            remaining -= request as u64;
            *transferred += request as u64;
            self.progress(*transferred, total_size);
        }
        Ok(())
    }

    /// 上传 Programmer（C++ `uploadProgrammer` 全流程）。
    ///
    /// `query_sahara_identity`：true = 先进命令模式读设备信息再传输；
    /// false = 跳过命令查询（VIP 首传尝试）。返回时设备处于 Firehose 就绪状态。
    pub fn upload_programmer(
        &mut self,
        programmer_path: &Path,
        device_info: &mut DeviceInfo,
        query_sahara_identity: bool,
        mut end_transfer_status: Option<&mut u32>,
    ) -> Result<()> {
        if let Some(status) = end_transfer_status.as_mut() {
            **status = 0;
        }
        let mut programmer = std::fs::File::open(programmer_path)
            .map_err(|e| Error::io(format!("打开 Programmer 失败：{e}")))?;
        let file_len = programmer
            .metadata()
            .map_err(|e| Error::io(format!("读取 Programmer 元数据失败：{e}")))?
            .len();
        if file_len == 0 {
            return Err(Error::invalid_input("Programmer 文件为空"));
        }

        self.log_line("等待 Sahara Hello 数据包…");
        let hello = self.wait_for_hello(60_000)?;

        let mut image_hello = hello.clone();
        if query_sahara_identity {
            match self.read_device_info(&hello, device_info) {
                Ok(next_hello) => image_hello = next_hello,
                Err(err) => {
                    self.log_line(&format!(
                        "Sahara 设备信息读取未完整完成，恢复映像传输模式：{err}"
                    ));
                    image_hello = self.wait_for_hello(60_000)?;
                }
            }
        } else {
            let version = read_le_u32(&hello, 8).unwrap_or(0);
            device_info.sahara_version = version.to_string();
            self.log_line(&format!(
                "Sahara 版本 {version}，跳过命令态查询，直接传输 Programmer"
            ));
        }
        let packet = image_hello;

        // 设备芯片已从 Sahara 身份查询得到：若引导文件里带有明确的芯片标记但与设备
        // 不一致，提前给出提示（如 Y700-3 的 SM8650 误选了 8e5 的 prog_firehose_ddr.elf）。
        // 只提示不阻断：有些通用引导带多组标记，不能仅凭字符串判死。
        if let Some(device_chip) =
            chip::chip_code_from_device_info(&device_info.model, &device_info.msm_id)
        {
            use std::io::{Read as _, Seek as _, SeekFrom};
            let probe_len = file_len.min(4 * 1024 * 1024) as usize;
            let mut probe = vec![0u8; probe_len];
            if programmer.read_exact(&mut probe).is_ok() {
                let markers = chip::programmer_chip_markers(&probe);
                if !markers.is_empty()
                    && !markers.iter().any(|m| m.eq_ignore_ascii_case(&device_chip))
                {
                    self.log_line(&format!(
                        "注意：设备芯片为 {device_chip}，但所选引导文件内含 {} 标记，疑似机型/芯片不匹配；若设备拒绝引导，请改选与机型匹配的引导文件",
                        markers.join("/")
                    ));
                }
            }
            let _ = programmer.seek(SeekFrom::Start(0));
        }

        if query_sahara_identity {
            let identity = if !device_info.hwid.is_empty() {
                device_info.hwid.as_str()
            } else if !device_info.serial.is_empty() {
                device_info.serial.as_str()
            } else {
                device_info.msm_id.as_str()
            };
            if !identity.is_empty() {
                let model = if device_info.model.is_empty() { "Qualcomm" } else { device_info.model.as_str() };
                let brand = if device_info.brand.is_empty() { "Qualcomm" } else { device_info.brand.as_str() };
                let version = if device_info.sahara_version.is_empty() { "—" } else { device_info.sahara_version.as_str() };
                self.log_line(&format!(
                    "Sahara 设备信息：版本 {version}，{brand}，{model}，ID {identity}"
                ));
            } else {
                self.log_line(&format!(
                    "Sahara 版本 {}，命令查询未返回身份字段，将从 Firehose 日志补全",
                    if device_info.sahara_version.is_empty() { "—" } else { device_info.sahara_version.as_str() }
                ));
            }
        }

        let hello_version = read_le_u32(&packet, 8).unwrap_or(0);
        self.log_line(&format!("Sahara 版本 {hello_version}，发送 Hello Response"));
        self.send_hello_response(0, 2, 1)?;

        let total_timeout = SaharaTransferGuard::total_timeout_ms(file_len);
        let started = Instant::now();
        let mut guard = SaharaTransferGuard::for_image(file_len);
        let mut transferred: u64 = 0;
        loop {
            if started.elapsed().as_millis() as u64 > total_timeout {
                return Err(Error::timeout(format!(
                    "Sahara 传输总超时（>{} s，已传 {transferred} 字节）",
                    total_timeout / 1000
                )));
            }
            let (command, packet) = self.read_packet(10_000)?;
            match command {
                SAHARA_READ_DATA => {
                    if packet.len() < 20 {
                        return Err(Error::protocol("Sahara READ_DATA 包过短"));
                    }
                    let image_id = read_le_u32(&packet, 8).expect("len >= 20");
                    let offset = read_le_u32(&packet, 12).expect("len >= 20") as u64;
                    let length = read_le_u32(&packet, 16).expect("len >= 20") as u64;
                    self.note_out_of_order(&guard, image_id, offset, length);
                    if !guard.accept(offset, length) {
                        return Err(guard_rejection(offset, guard.requested_bytes(), transferred));
                    }
                    self.send_programmer_range(&mut programmer, offset, length, &mut transferred, file_len)?;
                }
                SAHARA_READ_DATA_64 => {
                    if packet.len() < 32 {
                        return Err(Error::protocol("Sahara READ_DATA_64 包过短"));
                    }
                    let image_id = read_le_u32(&packet, 8).expect("len >= 32");
                    let offset = read_le_u64(&packet, 16).expect("len >= 32");
                    let length = read_le_u64(&packet, 24).expect("len >= 32");
                    self.note_out_of_order(&guard, image_id, offset, length);
                    if !guard.accept(offset, length) {
                        return Err(guard_rejection(offset, guard.requested_bytes(), transferred));
                    }
                    self.send_programmer_range(&mut programmer, offset, length, &mut transferred, file_len)?;
                }
                SAHARA_END_TRANSFER => {
                    if packet.len() < 16 {
                        return Err(Error::protocol("Sahara END_TRANSFER 包过短"));
                    }
                    let status = read_le_u32(&packet, 12).expect("len >= 16");
                    if status != 0 {
                        if let Some(slot) = end_transfer_status {
                            *slot = status;
                        }
                        let label = programmer_path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| programmer_path.display().to_string());
                        return Err(Error::protocol(end_transfer_error(
                            status,
                            device_info,
                            &label,
                            false,
                        )));
                    }
                    let mut done = Vec::with_capacity(8);
                    push_le_u32(&mut done, SAHARA_DONE);
                    push_le_u32(&mut done, 8);
                    self.transport.write_all(&done, 3000)?;
                    let (command, _) = self.read_packet(5000)?;
                    if command != SAHARA_DONE_RESPONSE {
                        return Err(Error::protocol(format!(
                            "预期 Sahara DONE_RESPONSE，收到 0x{command:x}"
                        )));
                    }
                    self.progress(file_len, file_len);
                    self.log_line("Programmer 传输完成");
                    return Ok(());
                }
                other => {
                    return Err(Error::protocol(format!("未处理的 Sahara 命令：0x{other:x}")));
                }
            }
        }
    }

    /// 多镜像 Programmer 上传（对应 C++ `SaharaClient::uploadFirmwareImages`）。
    ///
    /// 9008devprg 这类开发引导包 Give 的不是单个 .elf，而是 `sahara_config` XML
    /// 列出的 8 个镜像：BootROM 按 image_id 逐个发 READ_DATA，主机按 id 回发文件。
    /// 镜像发完后设备常常直接进入 Firehose 而不再发 END_TRANSFER —— 此时短超时
    /// 后按成功返回（与 C++ 口径一致）。
    ///
    /// `images` 传入 `(image_id, 绝对路径)`；`programmer_image_id` 通常是 13。
    pub fn upload_firmware_images(
        &mut self,
        images: &[(u32, &Path)],
        device_info: &mut DeviceInfo,
        query_sahara_identity: bool,
        programmer_image_id: u32,
    ) -> Result<()> {
        if images.is_empty() {
            return Err(Error::invalid_input("Sahara 多镜像映射为空"));
        }

        // 先把所有镜像打开/校验完，避免传一半才发现缺文件（设备会卡在 Sahara）。
        let mut opened: Vec<(u32, std::fs::File, u64)> = Vec::with_capacity(images.len());
        let mut total = 0u64;
        for (image_id, path) in images {
            if opened.iter().any(|(id, _, _)| id == image_id) {
                return Err(Error::invalid_input(format!("Sahara 镜像 ID 重复：{image_id}")));
            }
            let file = std::fs::File::open(path).map_err(|e| {
                Error::io(format!("打开 Sahara 镜像失败（ID {image_id}）：{}（{e}）", path.display()))
            })?;
            let len = file
                .metadata()
                .map_err(|e| Error::io(format!("读取 Sahara 镜像元数据失败：{e}")))?
                .len();
            if len == 0 {
                return Err(Error::invalid_input(format!("Sahara 镜像为空（ID {image_id}）：{}", path.display())));
            }
            total += len;
            opened.push((*image_id, file, len));
        }

        self.log_line(&format!(
            "等待 Sahara Hello 数据包（多镜像模式，共 {} 个镜像 / {total} 字节）…",
            images.len()
        ));
        let hello = self.wait_for_hello(60_000)?;
        let mut image_hello = hello;
        if query_sahara_identity {
            match self.read_device_info(&image_hello, device_info) {
                Ok(next) => image_hello = next,
                Err(err) => {
                    self.log_line(&format!("Sahara 设备信息读取未完整完成，恢复映像传输模式：{err}"));
                    image_hello = self.wait_for_hello(60_000)?;
                }
            }
        } else {
            let version = read_le_u32(&image_hello, 8).unwrap_or(0);
            device_info.sahara_version = version.to_string();
            self.log_line(&format!("Sahara 版本 {version}，直接进入多镜像传输"));
        }

        let hello_version = read_le_u32(&image_hello, 8).unwrap_or(0);
        self.log_line(&format!("Sahara 版本 {hello_version}，发送 Hello Response"));
        self.send_hello_response(0, 2, 1)?;

        let total_timeout = SaharaTransferGuard::total_timeout_ms(total);
        let started = Instant::now();
        let mut served = 0u64;
        let mut programmer_served = false;
        let mut last_image = 0u32;
        // 每个镜像的 offset 都从 0 重新计，切到新 image_id 时重置请求流保护。
        let mut guard = SaharaTransferGuard::default();
        // 9008devprg（Sahara v3 多镜像）是**多轮**引导：每轮设备发 Hello → 请求一批
        // 镜像 → END_TRANSFER/DONE/DONE_RESPONSE。`DONE_RESPONSE.status == 0` 表示设备
        // 还有镜像要收（高通 QSaharaServer："Still More images to be uploaded, entering
        // Hello wait state"），设备会重新 Hello 进入下一轮；`status == 1` 才是全部完成。
        // 轮数由设备决定（8e5 实测超过 2 轮），不能写死上限，否则会在 programmer（13）
        // 还没被请求时就提前 return，上层发 configure 必然等不到 Firehose 应答。
        let mut stage: u32 = 1;
        let mut awaiting_next_stage = false;
        'round: loop {
            if started.elapsed().as_millis() as u64 > total_timeout {
                return Err(Error::timeout(format!(
                    "Sahara 多镜像传输总超时（>{} s，已传 {served} 字节）",
                    total_timeout / 1000
                )));
            }
            if self.is_cancelled() {
                return Err(Error::cancelled());
            }

            // 引导镜像发完后设备常直接跳 Firehose、不再回复：缩短等待窗口；
            // 刚收到「还有镜像待发送」时则给足下一轮 Hello 的等待窗口。
            let timeout = if awaiting_next_stage {
                NEXT_STAGE_HELLO_WAIT_MS
            } else if programmer_served {
                3000
            } else {
                10_000
            };
            let (command, packet) = match self.read_packet(timeout) {
                Ok(v) => v,
                Err(err)
                    if programmer_served
                        && !awaiting_next_stage
                        && err.is(kun_core::ErrorKind::Timeout) =>
                {
                    self.log_line(&format!(
                        "Programmer（镜像 {last_image}）已发送，设备未再回复，按已进入 Firehose 处理"
                    ));
                    self.progress(total, total);
                    return Ok(());
                }
                Err(err) if awaiting_next_stage && err.is(kun_core::ErrorKind::Timeout) => {
                    return Err(Error::timeout(format!(
                        "Sahara 第 {stage} 阶段结束但设备仍有镜像待发送，等待第 {} 阶段 Hello 超时（{timeout} ms）",
                        stage + 1
                    )));
                }
                Err(err) => return Err(err),
            };

            let (image_id, offset, length) = match command {
                SAHARA_HELLO => {
                    let version = read_le_u32(&packet, 8).unwrap_or(0);
                    if awaiting_next_stage {
                        self.log_line(&format!(
                            "Sahara 进入第 {} 阶段（版本 {version}），继续等待引导镜像 {programmer_image_id}",
                            stage + 1
                        ));
                        stage += 1;
                    } else {
                        self.log_line(&format!(
                            "[Sahara][DEBUG] 未预期的 Hello（阶段 {stage}，版本 {version}），重发 Hello Response"
                        ));
                    }
                    self.send_hello_response(0, 2, 1)?;
                    awaiting_next_stage = false;
                    guard = SaharaTransferGuard::default();
                    last_image = 0;
                    continue 'round;
                }
                SAHARA_READ_DATA => {
                    if packet.len() < 20 {
                        return Err(Error::protocol("Sahara READ_DATA 包过短"));
                    }
                    (
                        read_le_u32(&packet, 8).expect("len >= 20"),
                        read_le_u32(&packet, 12).expect("len >= 20") as u64,
                        read_le_u32(&packet, 16).expect("len >= 20") as u64,
                    )
                }
                SAHARA_READ_DATA_64 => {
                    if packet.len() < 32 {
                        return Err(Error::protocol("Sahara READ_DATA_64 包过短"));
                    }
                    (
                        read_le_u32(&packet, 8).expect("len >= 32"),
                        read_le_u64(&packet, 16).expect("len >= 32"),
                        read_le_u64(&packet, 24).expect("len >= 32"),
                    )
                }
                SAHARA_END_TRANSFER => {
                    if packet.len() < 16 {
                        return Err(Error::protocol("Sahara END_TRANSFER 包过短"));
                    }
                    let status = read_le_u32(&packet, 12).expect("len >= 16");
                    if status != 0 {
                        let label = format!("多镜像清单（{} 个镜像）", images.len());
                        return Err(Error::protocol(end_transfer_error(
                            status,
                            device_info,
                            &label,
                            true,
                        )));
                    }
                    let mut done = Vec::with_capacity(8);
                    push_le_u32(&mut done, SAHARA_DONE);
                    push_le_u32(&mut done, 8);
                    self.transport.write_all(&done, 3000)?;
                    // 设备刚收完 programmer（13）常直接跳进 Firehose、不再回 DONE_RESPONSE；
                    // 这种静默按成功处理（QSaharaServer：「Target requested image 13 which
                    // is DeviceProgrammer. Forcing QUIT ... SUCCESS」）。
                    let programmer_last_requested =
                        programmer_image_id != 0 && last_image == programmer_image_id;
                    let (reply, done_packet) = match self.read_packet(5000) {
                        Ok(v) => v,
                        Err(err)
                            if (programmer_served || programmer_last_requested)
                                && err.is(kun_core::ErrorKind::Timeout) =>
                        {
                            self.log_line(&format!(
                                "Programmer（镜像 {last_image}）已发送，设备未再回复，按已进入 Firehose 处理"
                            ));
                            self.progress(total, total);
                            return Ok(());
                        }
                        Err(err) => return Err(err),
                    };
                    if reply != SAHARA_DONE_RESPONSE {
                        return Err(Error::protocol(format!(
                            "预期 Sahara DONE_RESPONSE，收到 0x{reply:x}"
                        )));
                    }

                    // 12 字节 DONE_RESPONSE：offset 8 的 status 是权威口径（0=仍有镜像
                    // 待发送，1=全部完成）；经典 8 字节（无 status 字段）按完成处理。
                    // 若设备刚收完 programmer（13），无论 status 都按完成处理，同
                    // QSaharaServer 的强制收尾口径。
                    let more_pending = if programmer_last_requested {
                        false
                    } else if done_packet.len() >= DONE_RESP_WITH_STATUS_LEN {
                        let status = read_le_u32(&done_packet, 8).expect("len >= 12");
                        match status {
                            DONE_RESP_STATUS_PENDING => true,
                            DONE_RESP_STATUS_COMPLETE => false,
                            other => {
                                return Err(Error::protocol(format!(
                                    "Sahara DONE_RESPONSE 状态异常：{other}（期待 0=仍有镜像待发送 / 1=全部完成）"
                                )));
                            }
                        }
                    } else {
                        false
                    };

                    self.log_line(&format!("Sahara 第 {stage} 阶段传输完成"));
                    if more_pending {
                        self.log_line(&format!(
                            "[Sahara][DEBUG] DONE_RESPONSE status=0：第 {stage} 阶段结束，设备仍有镜像待发送，等待下一阶段 Hello"
                        ));
                        awaiting_next_stage = true;
                        continue 'round;
                    }

                    self.progress(total, total);
                    self.log_line("Sahara 多镜像传输完成");
                    // 所有阶段结束。若清单里明明有 programmer 镜像（通常 13）却一次都
                    // 没被请求，多半是清单与机型不匹配；随后 Firehose 必然不应答，先留
                    // 一条可定位的日志。
                    if programmer_image_id != 0 && !programmer_served {
                        self.log_line(&format!(
                            "注意：Sahara 已结束，但设备从未请求引导镜像 {programmer_image_id}；\
                             若随后 Firehose 无响应，请核对 qsahara_device_programmer.xml 与机型是否匹配"
                        ));
                    }
                    return Ok(());
                }
                other => {
                    return Err(Error::protocol(format!("未处理的 Sahara 命令：0x{other:x}")));
                }
            };

            let Some(index) = opened.iter().position(|(id, _, _)| *id == image_id) else {
                let ids: Vec<String> = opened.iter().map(|(id, _, _)| id.to_string()).collect();
                return Err(Error::protocol(format!(
                    "设备请求了未提供的 Sahara 镜像 ID {image_id}（已提供：{}）",
                    ids.join(", ")
                )));
            };
            self.log_line(&format!(
                "Sahara 请求镜像 {image_id}：offset={offset}, length={length}"
            ));
            if image_id != last_image {
                guard = SaharaTransferGuard::for_image(opened[index].2);
            }
            if !guard.accept(offset, length) {
                return Err(Error::protocol(format!(
                    "Sahara 镜像 {image_id} 的 READ_DATA 请求异常（累计索要 {} 字节仍反复请求 offset={offset}，超出保护上限），已中止",
                    guard.requested_bytes()
                )));
            }
            last_image = image_id;
            let (_, file, _) = &mut opened[index];
            self.send_programmer_range(file, offset, length, &mut served, total)?;
            if image_id == programmer_image_id {
                programmer_served = true;
            }
        }
    }

    /// 设备发来乱序/回读请求时留一条 `[Sahara][DEBUG]`（UI 日志会过滤，仅 CLI/原始日志可见），
    /// 便于真机复核多 ELF 容器（`.melf`）的读取顺序；正常顺序读不刷日志。
    fn note_out_of_order(
        &mut self,
        guard: &SaharaTransferGuard,
        image_id: u32,
        offset: u64,
        length: u64,
    ) {
        if guard.is_out_of_order(offset) {
            self.log_line(&format!(
                "[Sahara][DEBUG] READ_DATA 乱序/回读 image={image_id} offset={offset} length={length}（已读到 {}，累计回发 {} 字节）",
                guard.max_end(),
                guard.requested_bytes()
            ));
        }
    }

    /// 连接期探测：设备已经完成 Programmer 传输时（END_TRANSFER 已到），仅补一次 DONE 握手。
    pub fn finish_pending_transfer(&mut self) -> Result<()> {
        let (command, packet) = self.read_packet(2500)?;
        if command != SAHARA_END_TRANSFER || packet.len() < 16 {
            return Err(Error::protocol(format!(
                "期待 Sahara END_TRANSFER，收到 0x{command:x}"
            )));
        }
        let status = read_le_u32(&packet, 12).expect("len >= 16");
        if status != 0 {
            return Err(Error::protocol(format!("Sahara END_TRANSFER 状态异常：{status}")));
        }
        let mut done = Vec::with_capacity(8);
        push_le_u32(&mut done, SAHARA_DONE);
        push_le_u32(&mut done, 8);
        self.transport.write_all(&done, 3000)?;
        let (command, _) = self.read_packet(5000)?;
        if command != SAHARA_DONE_RESPONSE {
            return Err(Error::protocol(format!(
                "期待 Sahara DONE_RESPONSE，收到 0x{command:x}"
            )));
        }
        self.log_line("检测到已完成的 Programmer 传输，Sahara DONE 已确认");
        Ok(())
    }
}

fn guard_rejection(offset: u64, requested_bytes: u64, transferred: u64) -> Error {
    Error::protocol(format!(
        "Sahara READ_DATA 请求失控（累计索要 {requested_bytes} 字节 / 已传 {transferred} 字节，仍反复请求 offset={offset}），已中止"
    ))
}

fn apply_hardware_id(data: Vec<u8>, device_info: &mut DeviceInfo, oem_id: &mut u32) {
    if data.len() >= 8 {
        let hw = read_le_u64(&data, 0).expect("len >= 8");
        let hardware_id = format!("{hw:016x}");
        device_info.hwid = hardware_id.clone();
        device_info.msm_id = hardware_id[..8].to_string();
        *oem_id = u32::from_str_radix(&hardware_id[8..12], 16).unwrap_or(0);
    }
}

fn hex_lower(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len() * 2);
    for byte in data {
        let _ = write!(out, "{byte:02x}");
    }
    out
}
