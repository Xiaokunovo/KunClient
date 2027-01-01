//! `xflash` — DA2 的 XFlash 协议会话（DA 起来之后的全部存储操作）。
//!
//! 对应 C++ 的 `MtkXflash.h/.cpp`。
//!
//! 包格式（来源：mtkclient DA/xflash/xflash_lib.py）：
//!   每个包 = 12 字节包头 <III[magic=0xFEEEEEEF][datatype][length]> + payload；
//!   命令字 u32 **小端**；状态用 status() 读回来（0 = OK，其余见错误码编码）。
//!
//! 典型时序：
//!   jump_da → 读 1 字节 0xC0 → sync_da() → setup_env() → setup_hw_init()
//!   → xread() 应等于 <I SYNC_SIGNAL> → get_connection_agent()
//!   →（若 agent == "brom"）send_emi() → boot_to(DA2) → 之后即可读写。
//!
//! 🔴 本会话**不持有** transport 的所有权（归 BromSession），因为 JUMP_DA 之后
//!    设备会以 PID 0x2001 重新枚举、需要换一个 COM 口 —— 换口由上层
//!    （device_session）调 BromSession::replace_transport 完成。
//!
//! 存储操作里的「DA 干净拒绝」与「帧边界失步」分开处理（见 read_to_device 的
//! clean_reject 说明）：前者不毒化会话，后者置 is_usable = false。

use std::io::{Read, Write};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use kun_core::{Error, Result};

use crate::transport::{SharedTransport, lock_transport};
use crate::types::{
    DaStorage, K_DA_READY_BYTE, K_XFLASH_MAGIC, K_XFLASH_MAX_PACKET_FALLBACK,
    K_XFLASH_PACKET_HEADER_LEN, K_XFLASH_PARAM_CHUNK, K_XFLASH_STATUS_COMPLETE,
    K_XFLASH_STATUS_CONTINUE, K_XFLASH_SYNC_SIGNAL, LogFn, ProgressFn, StorageType, UfsPartitionType,
    XCmd, XDataType,
};

const FRAME_TIMEOUT_MS: u64 = 5000;
const DATA_TIMEOUT_MS: u64 = 30000;
const K_MAX_CONTINUE_ROUNDS: usize = 4096; // 进度轮询硬上限，防设备侧死循环
const K_MAX_PACKET: u32 = 64 * 1024 * 1024;
const EMI_SETTLE_DELAY: Duration = Duration::from_millis(10);

/// 帧级错误的哨兵值（status() 返回它表示包头不对/读不满）。
pub const XFLASH_FRAME_ERROR: i64 = -1;

fn le_u32(value: u32) -> [u8; 4] {
    value.to_le_bytes()
}

fn rd_le16(bytes: &[u8]) -> u16 {
    u16::from_le_bytes([bytes[0], bytes[1]])
}

fn rd_le32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

/// XFlash 的 storage 参数是 pack("<IIQQ", storage, parttype, addr, size) + NandExtension(8×u32=0)
/// 共 24 + 32 = 56 字节。NandExtension 全零 = cellusage uni / addr_type logical / raw。
fn storage_param(storage: DaStorage, part_type: u32, addr: u64, size: u64) -> [u8; 56] {
    let mut param = [0u8; 56];
    param[..4].copy_from_slice(&(storage as u32).to_le_bytes());
    param[4..8].copy_from_slice(&part_type.to_le_bytes());
    param[8..16].copy_from_slice(&addr.to_le_bytes());
    param[16..24].copy_from_slice(&size.to_le_bytes());
    // 24..55 保持 0（NandExtension）
    param
}

fn valid_storage_range(addr: u64, size: u64) -> Result<()> {
    if size == 0
        || addr % 512 != 0
        || size % 512 != 0
        || size > u64::MAX - addr
    {
        return Err(Error::invalid_input("存储范围无效：长度为零、未按 512 对齐或地址/长度溢出"));
    }
    Ok(())
}

/// XFlash DA2 会话。
pub struct XflashSession {
    tp: SharedTransport,
    cancel: Option<Arc<AtomicBool>>,
    progress: Option<ProgressFn>,
    log_fn: Option<LogFn>,
    usable: bool,
    /// 存储传输进行中；clean reject 置位表示会话保持可用。
    transfer_complete: bool,
    write_packet: u32,
    read_packet: u32,
}

impl XflashSession {
    pub fn new(transport: SharedTransport) -> Self {
        Self {
            tp: transport,
            cancel: None,
            progress: None,
            log_fn: None,
            usable: true,
            transfer_complete: false,
            write_packet: 0x400,
            read_packet: K_XFLASH_MAX_PACKET_FALLBACK,
        }
    }

    /// 共享取消信号（`Arc<AtomicBool>`）。长循环里轮询。
    pub fn set_cancel_fn(&mut self, cancel: Arc<AtomicBool>) {
        self.cancel = Some(cancel);
    }

    /// 进度回调（已写入/已读出字节, 总字节）。
    pub fn set_progress_fn(&mut self, progress: ProgressFn) {
        self.progress = Some(progress);
    }

    pub fn set_log_fn(&mut self, log: LogFn) {
        self.log_fn = Some(log);
    }

    pub fn transport(&self) -> SharedTransport {
        Arc::clone(&self.tp)
    }

    pub fn is_usable(&self) -> bool {
        self.usable
    }

    pub fn write_packet_size(&self) -> u32 {
        self.write_packet
    }

    pub fn read_packet_size(&self) -> u32 {
        self.read_packet
    }

    fn cancelled(&self) -> bool {
        self.cancel.as_ref().is_some_and(|c| c.load(Ordering::Acquire))
    }

    fn log(&self, level: &str, message: impl AsRef<str>) {
        if let Some(log) = &self.log_fn {
            log(level, message.as_ref());
        }
    }

    fn report(&self, done: u64, total: u64) {
        if let Some(progress) = &self.progress {
            progress(done, total);
        }
    }

    fn xflash_packet_header(datatype: XDataType, payload_len: u32) -> [u8; K_XFLASH_PACKET_HEADER_LEN] {
        let mut header = [0u8; K_XFLASH_PACKET_HEADER_LEN];
        header[..4].copy_from_slice(&K_XFLASH_MAGIC.to_le_bytes());
        header[4..8].copy_from_slice(&datatype.value().to_le_bytes());
        header[8..12].copy_from_slice(&payload_len.to_le_bytes());
        header
    }

    // ── 帧原语 ──────────────────────────────────────────────────────────────

    /// 参考实现 xsend(data)：正文就是 data（命令即 payload，4 字节小端）。
    /// 不额外给 payload 时，正文 = leU32(cmd) —— **不是空负载**。
    pub fn xsend(&self, cmd: XCmd, data_type: XDataType, payload: &[u8]) -> Result<()> {
        if !self.usable || self.cancelled() {
            return Err(Error::protocol("DA 会话未打开或已失效"));
        }
        let body: Vec<u8> = if payload.is_empty() {
            le_u32(cmd.value()).to_vec()
        } else {
            payload.to_vec()
        };
        if body.len() as u64 > K_MAX_PACKET as u64 {
            return Err(Error::invalid_input("xsend 负载超长"));
        }
        let header = Self::xflash_packet_header(data_type, body.len() as u32);
        let mut tp = lock_transport(&self.tp);
        tp.write_all(&header)?;
        if !body.is_empty() {
            tp.write_all(&body)?;
        }
        Ok(())
    }

    /// 发一个命令帧（ProtocolFlow，payload = le32(cmd)）。
    pub fn xsend_cmd(&self, cmd: XCmd) -> Result<()> {
        self.xsend(cmd, XDataType::ProtocolFlow, &[])
    }

    /// 读一个数据包（自动吃掉 12 字节包头）。
    pub fn xread(&self, timeout_ms: u64) -> Result<Vec<u8>> {
        if !self.usable || self.cancelled() {
            return Err(Error::protocol("DA 会话未打开或已失效"));
        }
        let header = {
            let mut tp = lock_transport(&self.tp);
            tp.read_exact(K_XFLASH_PACKET_HEADER_LEN, timeout_ms)?
        };
        if header.len() != K_XFLASH_PACKET_HEADER_LEN {
            return Err(Error::timeout("xread：包头读取不足"));
        }
        if rd_le32(&header[..4]) != K_XFLASH_MAGIC {
            let got = rd_le32(&header[..4]);
            self.log("error", format!("xread：包头 magic 不对（0x{got:08X}）"));
            return Err(Error::protocol(format!("xread：包头 magic 不对（0x{got:08X}）")));
        }
        let length = rd_le32(&header[8..12]);
        if length > K_MAX_PACKET {
            self.log("error", format!("xread：包长异常（{length}）"));
            return Err(Error::protocol(format!("xread：包长异常（{length}）")));
        }
        let mut payload = Vec::new();
        if length > 0 {
            payload = {
                let mut tp = lock_transport(&self.tp);
                tp.read_exact(length as usize, timeout_ms)?
            };
            if payload.len() != length as usize {
                self.log("error", format!("xread：数据不足（{}/{}）", payload.len(), length));
                return Err(Error::timeout(format!("xread：数据不足（{}/{}）", payload.len(), length)));
            }
        }
        Ok(payload)
    }

    /// 读一个状态包。返回 XFLASH_FRAME_ERROR 表示包头/长度不对；否则返回状态值（0 = OK）。
    pub fn status(&self, timeout_ms: u64) -> i64 {
        if !self.usable || self.cancelled() {
            return XFLASH_FRAME_ERROR;
        }
        let header = {
            let mut tp = lock_transport(&self.tp);
            match tp.read_exact(K_XFLASH_PACKET_HEADER_LEN, timeout_ms) {
                Ok(h) => h,
                Err(_) => return XFLASH_FRAME_ERROR,
            }
        };
        if header.len() != K_XFLASH_PACKET_HEADER_LEN {
            return XFLASH_FRAME_ERROR;
        }
        if rd_le32(&header[..4]) != K_XFLASH_MAGIC {
            self.log("error", format!("status：包头 magic 不对（0x{:08X}）", rd_le32(&header[..4])));
            return XFLASH_FRAME_ERROR;
        }
        let length = rd_le32(&header[8..12]);
        // 长度 2/4 是短状态包；其余必须 ≥4 且 4 的倍数、≤64 KiB
        if length != 2 && !(length >= 4 && length <= 64 * 1024 && length % 4 == 0) {
            return XFLASH_FRAME_ERROR;
        }

        let payload = {
            let mut tp = lock_transport(&self.tp);
            match tp.read_exact(length as usize, timeout_ms) {
                Ok(p) => p,
                Err(_) => return XFLASH_FRAME_ERROR,
            }
        };
        if payload.len() != length as usize {
            return XFLASH_FRAME_ERROR;
        }

        if length == 2 {
            let value = rd_le16(&payload);
            return if value == 0 { 0 } else { value as i64 };
        }
        if length == 4 {
            let value = rd_le32(&payload);
            if value == 0 || value == K_XFLASH_MAGIC {
                return 0;
            }
            return value as i64;
        }
        rd_le32(&payload) as i64
    }

    fn status_text(status: i64) -> String {
        if status == XFLASH_FRAME_ERROR {
            return "帧错误（包头/长度不对）".to_string();
        }
        let value = status as u32;
        let severity = value >> 30;
        let domain = (value >> 16) & 0xFF;
        let code = value & 0xFFFF;
        let sev_name = match severity {
            0 => "Success",
            1 => "Info",
            2 => "Warning",
            _ => "Error",
        };
        format!("{sev_name}（0x{value:08X}：severity={severity} domain={domain} code=0x{code:04X}）")
    }

    /// send_param：每个 param 单独一个包头，数据按 0x200 分块写；末尾读一次状态。
    /// 返回 Ok(true) = 参数被接受；Ok(false) = DA **完整地回了一个非 0 status 再拒绝**
    /// （帧边界完好，会话可继续用）；Err = 写失败/取消这类会失步的失败。
    /// 0xC0040050 按参考实现视为"可接受的拒绝"（少数 DA 用它表示参数已收下）。
    pub fn send_param(&self, params: &[&[u8]]) -> Result<bool> {
        if !self.usable || self.cancelled() {
            return Err(Error::protocol("DA 会话未打开或已失效"));
        }
        for param in params {
            if self.cancelled() {
                return Err(Error::cancelled());
            }
            if param.len() as u64 > K_MAX_PACKET as u64 {
                return Err(Error::invalid_input("param 超长"));
            }
            let header = Self::xflash_packet_header(XDataType::ProtocolFlow, param.len() as u32);
            {
                let mut tp = lock_transport(&self.tp);
                tp.write_all(&header)?;
                let mut pos = 0usize;
                while pos < param.len() {
                    if self.cancelled() {
                        return Err(Error::cancelled());
                    }
                    let size = K_XFLASH_PARAM_CHUNK.min(param.len() - pos);
                    tp.write_all(&param[pos..pos + size])?;
                    pos += size;
                }
            }
        }

        let st = self.status(FRAME_TIMEOUT_MS);
        if st == 0 {
            return Ok(true);
        }
        if st as u32 == 0xC0040050 {
            // 参考实现把这一条当"可接受"（少数 DA 用它表示参数已收下）。
            self.log("warning", "send_param 返回 0xC0040050（按参考实现视为可接受）");
            return Ok(true);
        }
        // 🔴 走到这里说明 DA **完整地回了一个状态包**再拒绝 —— 帧边界没坏。
        self.log("error", format!("send_param 失败：{}", Self::status_text(st)));
        Ok(false)
    }

    /// 发一个数据包：12 字节包头 + 按通道包长分块的数据；末尾读一次状态。
    pub fn send_data(&self, data: &[u8]) -> Result<()> {
        if !self.usable || self.cancelled() {
            return Err(Error::protocol("DA 会话未打开或已失效"));
        }
        if data.len() as u64 > K_MAX_PACKET as u64 {
            return Err(Error::invalid_input("send_data 负载超长"));
        }
        let header = Self::xflash_packet_header(XDataType::ProtocolFlow, data.len() as u32);
        {
            let mut tp = lock_transport(&self.tp);
            tp.write_all(&header)?;
            let max_packet = tp.max_write_packet().max(1);
            let mut pos = 0usize;
            while pos < data.len() {
                if self.cancelled() {
                    return Err(Error::cancelled());
                }
                let size = max_packet.min(data.len() - pos);
                tp.write_all(&data[pos..pos + size])?;
                pos += size;
            }
        }
        let st = self.status(FRAME_TIMEOUT_MS);
        if st == 0 {
            return Ok(());
        }
        self.log("error", format!("send_data 失败：{}", Self::status_text(st)));
        Err(Error::protocol(format!("send_data 失败：{}", Self::status_text(st))))
    }

    /// ack = 一个 length=4、内容为 0 的 PROTOCAL_FLOW 包；随后读一次状态。
    /// ⚠️ 部分芯片（dacode 0x6781）用 <IIII 单包写法，本实现统一用 <III + <I 双写。
    pub fn ack(&self) -> Result<()> {
        self.send_flow_packet(&le_u32(0))?;
        let st = self.status(FRAME_TIMEOUT_MS);
        if st == 0 {
            Ok(())
        } else {
            Err(Error::protocol(format!("ack 状态非 0：{}", Self::status_text(st))))
        }
    }

    /// 直接发一个 PROTOCAL_FLOW 包（payload 任意长度；ack / SYNC / EMI 长度都用它）。
    pub fn send_flow_packet(&self, payload: &[u8]) -> Result<()> {
        if !self.usable || self.cancelled() {
            return Err(Error::protocol("DA 会话未打开或已失效"));
        }
        if payload.len() as u64 > K_MAX_PACKET as u64 {
            return Err(Error::invalid_input("payload 超长"));
        }
        let header = Self::xflash_packet_header(XDataType::ProtocolFlow, payload.len() as u32);
        let mut tp = lock_transport(&self.tp);
        tp.write_all(&header)?;
        if !payload.is_empty() {
            tp.write_all(payload)?;
        }
        Ok(())
    }

    /// DEVICE_CTRL 查询：`xsend(DeviceCtrl) → status → xsend(cmd) → status → [param?] → out`。
    /// param 为空时读回一个数据包作为 out。
    pub fn send_dev_ctrl(&self, cmd: XCmd, param: &[u8]) -> Result<Vec<u8>> {
        if !self.xsend_cmd(XCmd::DeviceCtrl).is_ok() {
            return Err(Error::protocol("DEVICE_CTRL 发送失败"));
        }
        let s1 = self.status(FRAME_TIMEOUT_MS);
        if s1 != 0 {
            if s1 as u32 != 0xC0010004 {
                self.log("error", format!("DEVICE_CTRL 失败：{}", Self::status_text(s1)));
            }
            return Err(Error::protocol(format!("DEVICE_CTRL 失败：{}", Self::status_text(s1))));
        }
        self.xsend_cmd(cmd)?;
        let s2 = self.status(FRAME_TIMEOUT_MS);
        if s2 != 0 {
            if s2 as u32 != 0xC0010004 {
                self.log(
                    "error",
                    format!("设备控制 0x{:06X} 失败：{}", cmd.value(), Self::status_text(s2)),
                );
            }
            return Err(Error::protocol(format!(
                "设备控制 0x{:06X} 失败：{}",
                cmd.value(),
                Self::status_text(s2)
            )));
        }
        if param.is_empty() {
            return self.xread(FRAME_TIMEOUT_MS);
        }
        match self.send_param(&[param])? {
            true => Ok(Vec::new()),
            false => Err(Error::protocol("设备控制参数被拒")),
        }
    }

    // ── DA2 初始化 ──────────────────────────────────────────────────────────

    /// 等设备发 0xC0。DA1 起来后先发 1 字节 0xC0；设备可能顺带吐串口日志，跳过并记录。
    pub fn wait_da_ready(&self) -> Result<()> {
        {
            let tp = lock_transport(&self.tp);
            if !tp.is_open() {
                return Err(Error::transport("DA 口未打开"));
            }
        }
        const MAX_READS: usize = 40;
        for _ in 0..MAX_READS {
            if self.cancelled() {
                return Err(Error::cancelled());
            }
            let one = {
                let mut tp = lock_transport(&self.tp);
                tp.read_exact(1, 250)?
            };
            if one.is_empty() {
                continue;
            }
            if one[0] == K_DA_READY_BYTE {
                self.log("success", "DA 已就绪（收到 0xC0）");
                return Ok(());
            }
            self.log("info", format!("DA 口杂散字节 0x{:02X}（已跳过）", one[0]));
        }
        Err(Error::timeout("等待 DA 就绪超时（未收到 0xC0）"))
    }

    /// 发 SYNC_SIGNAL（参考实现 Sync：xsend(pack("<I", 0x434E5953))）。
    pub fn sync_da(&self) -> Result<()> {
        self.send_flow_packet(&K_XFLASH_SYNC_SIGNAL.to_le_bytes())
    }

    pub fn setup_env(&self) -> Result<()> {
        self.xsend_cmd(XCmd::SetupEnvironment)?;
        // pack("<IIIII", da_log_level, log_channel, system_os, ufs_provision, 0)
        //   log_level=2 / log_channel=2(USB) / system_os=1(LINUX) / ufs=0 / 0
        let mut param = [0u8; 20];
        param[..4].copy_from_slice(&2u32.to_le_bytes());
        param[4..8].copy_from_slice(&2u32.to_le_bytes());
        param[8..12].copy_from_slice(&1u32.to_le_bytes());
        if !self.send_param(&[&param])? {
            return Err(Error::protocol("SETUP_ENVIRONMENT 参数被拒"));
        }
        Ok(())
    }

    pub fn setup_hw_init(&self) -> Result<()> {
        self.xsend_cmd(XCmd::SetupHwInitParams)?;
        if !self.send_param(&[&le_u32(0)])? {
            return Err(Error::protocol("SETUP_HW_INIT_PARAMS 参数被拒"));
        }
        Ok(())
    }

    pub fn handshake_stage2(&mut self) -> Result<()> {
        self.sync_da()?;
        self.setup_env()?;
        self.setup_hw_init()?;

        let res = self.xread(FRAME_TIMEOUT_MS)?;
        if res.len() != 4 {
            return Err(Error::protocol("DA2 未回 SYNC 数据包"));
        }
        if rd_le32(&res) != K_XFLASH_SYNC_SIGNAL {
            return Err(Error::protocol(format!("DA2 SYNC 值不符（0x{:08X}）", rd_le32(&res))));
        }
        self.log("success", "DA2 会话已建立（SYNC 0x434E5953）");
        self.refresh_packet_size();
        Ok(())
    }

    // ── 信息查询 ────────────────────────────────────────────────────────────

    pub fn get_connection_agent(&self) -> Result<String> {
        let data = self.send_dev_ctrl(XCmd::GetConnectionAgent, &[])?;
        if self.status(FRAME_TIMEOUT_MS) != 0 {
            return Err(Error::protocol("GET_CONNECTION_AGENT 状态非 0"));
        }
        Ok(String::from_utf8_lossy(&data).trim().to_string())
    }

    pub fn get_da_version(&self) -> Result<String> {
        let data = self.send_dev_ctrl(XCmd::GetDaVersion, &[])?;
        if self.status(FRAME_TIMEOUT_MS) != 0 {
            return Err(Error::protocol("GET_DA_VERSION 状态非 0"));
        }
        Ok(String::from_utf8_lossy(&data).trim().to_string())
    }

    pub fn get_packet_length(&self) -> Result<(u32, u32)> {
        let data = self.send_dev_ctrl(XCmd::GetPacketLength, &[])?;
        if self.status(FRAME_TIMEOUT_MS) != 0 {
            return Err(Error::protocol("GET_PACKET_LENGTH 状态非 0"));
        }
        if data.len() < 8 {
            return Err(Error::protocol(format!("GET_PACKET_LENGTH 应答过短（{}）", data.len())));
        }
        Ok((rd_le32(&data[..4]), rd_le32(&data[4..8])))
    }

    /// 供上层复用：写入前先问一次最优包长（失败时回退 1MB / 0x400）。
    pub fn refresh_packet_size(&mut self) {
        match self.get_packet_length() {
            Ok((w, r)) => {
                // 写包必须是 512 的整数倍（scatter 扇区对齐）
                if w >= 512 {
                    self.write_packet = (w.min(K_MAX_PACKET) / 512) * 512;
                }
                if r >= 512 {
                    self.read_packet = (r.min(K_MAX_PACKET) / 512) * 512;
                }
                self.log(
                    "info",
                    format!("DA 最优包长：写 {} B / 读 {} B", self.write_packet, self.read_packet),
                );
            }
            Err(_) => {
                self.log(
                    "warning",
                    format!(
                        "未能取得 DA 包长，回退写 {} B / 读 {} B",
                        self.write_packet, self.read_packet
                    ),
                );
            }
        }
    }

    pub fn set_checksum_level(&self, level: u32) -> Result<()> {
        self.send_dev_ctrl(XCmd::SetChecksumLevel, &le_u32(level))?;
        Ok(())
    }

    pub fn set_reset_key(&self, key: u32) -> Result<()> {
        self.send_dev_ctrl(XCmd::SetResetKey, &le_u32(key))?;
        Ok(())
    }

    pub fn sla_enabled_status(&self) -> Result<bool> {
        let data = self.send_dev_ctrl(XCmd::SlaEnabledStatus, &[])?;
        if self.status(FRAME_TIMEOUT_MS) != 0 {
            return Err(Error::protocol("SLA_ENABLED_STATUS 状态非 0"));
        }
        let mut value: u32 = 0;
        for (i, byte) in data.iter().enumerate().take(4) {
            value |= (*byte as u32) << (8 * i);
        }
        Ok(value != 0)
    }

    pub fn get_chip_id(&self) -> Result<(u16, u16, u16)> {
        let data = self.send_dev_ctrl(XCmd::GetChipId, &[])?;
        if self.status(FRAME_TIMEOUT_MS) != 0 {
            return Err(Error::protocol("GET_CHIP_ID 状态非 0"));
        }
        if data.len() < 10 {
            return Err(Error::protocol(format!("GET_CHIP_ID 应答过短（{}）", data.len())));
        }
        Ok((rd_le16(&data[0..2]), rd_le16(&data[2..4]), rd_le16(&data[4..6])))
    }

    /// 探测设备的存储类型：先问 UFS，再问 eMMC。只发查询命令，不做任何读写，
    /// **不触碰存储传输**（失败也不会把会话置不可用）——
    /// 探测失败只表示"问不出来"，调用方应退回调用者给的提示值。
    /// 两个都问不出来时返回 Err（附带两条错误细节）。
    pub fn probe_storage_type(&self) -> Result<StorageType> {
        if !self.usable {
            return Err(Error::protocol("DA 会话未打开或已失效"));
        }
        if self.cancelled() {
            return Err(Error::cancelled());
        }

        // UFS 先问：UFS 机型上 GET_EMMC_INFO 通常返回错误码，反过来 eMMC 机型问
        // GET_UFS_INFO 同理，两者的"成功"不会同时出现，所以顺序只影响谁先命中。
        match query_dev_ctrl_quiet(self, XCmd::GetUfsInfo) {
            Ok(()) => {
                self.log("info", "设备存储类型探测：UFS");
                return Ok(StorageType::Ufs);
            }
            Err(e) => {
                if self.cancelled() {
                    return Err(Error::cancelled());
                }
                match query_dev_ctrl_quiet(self, XCmd::GetEmmcInfo) {
                    Ok(()) => {
                        self.log("info", "设备存储类型探测：eMMC");
                        return Ok(StorageType::Emmc);
                    }
                    Err(e2) => Err(Error::protocol(format!("{e}；{e2}"))),
                }
            }
        }
    }

    // ── 存储操作 ────────────────────────────────────────────────────────────

    pub fn send_emi(&self, emi: &[u8]) -> Result<()> {
        self.xsend_cmd(XCmd::InitExtRam)?;
        if self.status(FRAME_TIMEOUT_MS) != 0 {
            return Err(Error::protocol("INIT_EXT_RAM 状态非 0"));
        }
        std::thread::sleep(EMI_SETTLE_DELAY);
        self.send_flow_packet(&le_u32(emi.len() as u32))?;
        if !self.send_param(&[emi])? {
            return Err(Error::protocol("EMI 数据被拒（DRAM 初始化失败）"));
        }
        self.log("success", "DRAM 参数（EMI）已被设备接受");
        Ok(())
    }

    pub fn boot_to(&self, addr: u32, data: &[u8], settle_ms: u64) -> Result<()> {
        self.xsend_cmd(XCmd::BootTo)?;
        let s1 = self.status(FRAME_TIMEOUT_MS);
        if s1 != 0 {
            return Err(Error::protocol(format!("BOOT_TO 被拒：{}", Self::status_text(s1))));
        }

        // param = <QQ addr, len(da)>
        let mut param = [0u8; 16];
        param[..8].copy_from_slice(&(addr as u64).to_le_bytes());
        param[8..16].copy_from_slice(&(data.len() as u64).to_le_bytes());

        let header = Self::xflash_packet_header(XDataType::ProtocolFlow, param.len() as u32);
        {
            let mut tp = lock_transport(&self.tp);
            tp.write_all(&header)?;
            tp.write_all(&param)?;
        }
        self.send_data(data)?;

        if settle_ms > 0 {
            // 参考实现：sleep(timeout) 后再读状态（设备在引导 DA2）
            let step = 100u64;
            let mut waited = 0;
            while waited < settle_ms {
                if self.cancelled() {
                    return Err(Error::cancelled());
                }
                let step_now = step.min(settle_ms - waited);
                std::thread::sleep(Duration::from_millis(step_now));
                waited += step_now;
            }
        }

        let s2 = self.status(FRAME_TIMEOUT_MS);
        if s2 == 0 || s2 as u32 == K_XFLASH_SYNC_SIGNAL {
            self.log("success", format!("DA2 引导成功（0x{addr:08X}）"));
            return Ok(());
        }
        Err(Error::protocol(format!(
            "DA2 引导失败：{}（addr=0x{addr:08X}）",
            Self::status_text(s2)
        )))
    }

    /// size 是源数据长度；末块流式补零到 512 字节，addr 必须按扇区对齐。
    pub fn write_data(
        &mut self,
        addr: u64,
        storage: DaStorage,
        part_type: u32,
        data: &[u8],
    ) -> Result<()> {
        let mut cursor = std::io::Cursor::new(data);
        self.write_from_device(addr, data.len() as u64, storage, part_type, &mut cursor)
    }

    /// 地址与长度均须按 512 字节对齐；目标短写视为失败。
    pub fn write_from_device(
        &mut self,
        addr: u64,
        size: u64,
        storage: DaStorage,
        part_type: u32,
        source: &mut dyn Read,
    ) -> Result<()> {
        if !self.usable {
            return Err(Error::protocol("DA 会话未打开或已失效，请重新连接"));
        }
        if self.cancelled() {
            return Err(Error::cancelled());
        }
        let total = size.checked_add(511).map(|v| v & !511).ok_or_else(|| {
            Error::invalid_input("源设备镜像长度溢出")
        })?;
        valid_storage_range(addr, total)?;

        let result = self.write_from_device_inner(addr, size, total, storage, part_type, source);
        if result.is_err() && !self.transfer_complete {
            // StorageTransfer 语义：命令已开始但未完整收尾 → 帧边界不可信。
            self.usable = false;
        }
        self.transfer_complete = false;
        result
    }

    fn write_from_device_inner(
        &mut self,
        addr: u64,
        size: u64,
        total: u64,
        storage: DaStorage,
        part_type: u32,
        source: &mut dyn Read,
    ) -> Result<()> {
        // ① WRITE_DATA 声明目标与长度。
        //    DA 完整回了状态包（即使非 0）=「干净拒绝」，帧边界仍可信，置 transfer_complete
        //    让外层保留会话（与 read_to_device_inner 同一口径），不强迫重新引导 DA。
        self.xsend_cmd(XCmd::WriteData)?;
        let s1 = self.status(FRAME_TIMEOUT_MS);
        if s1 != 0 {
            self.transfer_complete = true;
            return Err(Error::protocol(format!("WRITE_DATA 被拒：{}", Self::status_text(s1))));
        }
        let param = storage_param(storage, part_type, addr, total);
        match self.send_param(&[&param]) {
            Ok(true) => {}
            Ok(false) => {
                self.transfer_complete = true;
                return Err(Error::protocol("WRITE_DATA 参数被拒"));
            }
            Err(e) => return Err(e),
        }

        // ② 分块送数据：每块 3 个 param（0 / 块校验和 / 数据）
        let packet = ((self.write_packet.clamp(512, K_MAX_PACKET) / 512) * 512) as usize;
        let mut pos = 0u64;
        while pos < total {
            if self.cancelled() {
                return Err(Error::cancelled());
            }
            let chunk_size = (packet as u64).min(total - pos) as usize;
            let remaining_source = size.saturating_sub(pos.min(size));
            let source_size = remaining_source.min(chunk_size as u64) as usize;
            let mut chunk = vec![0u8; chunk_size];
            let mut received = 0usize;
            while received < source_size {
                if self.cancelled() {
                    return Err(Error::cancelled());
                }
                let n = source.read(&mut chunk[received..source_size]).map_err(|e| {
                    Error::io(format!("源镜像读取失败：{e}"))
                })?;
                if n == 0 {
                    return Err(Error::io(format!(
                        "源镜像读取不足：已读 {received}/{source_size}"
                    )));
                }
                received += n;
            }
            // 块校验和：全部字节的 u8 累加后取低 16 位（末扇区补零也参与）。
            // 用 u64 预累加再截断：u32::sum 在 64MiB 全 0xFF 时 debug 会溢出 panic。
            let checksum_sum: u64 = chunk.iter().map(|&b| b as u64).sum();
            let checksum: u32 = (checksum_sum & 0xFFFF) as u32;
            let zero = le_u32(0);
            let checksum_le = checksum.to_le_bytes();
            match self.send_param(&[&zero, &checksum_le, &chunk]) {
                Ok(true) => {}
                Ok(false) => {
                    // DA 用状态包明确拒绝：干净拒绝，帧边界完好。
                    self.transfer_complete = true;
                    return Err(Error::protocol(format!("写入 0x{:X} 处失败", addr + pos)));
                }
                Err(e) => return Err(e),
            }
            pos += chunk_size as u64;
            self.report(pos, total);
        }

        let s2 = self.status(FRAME_TIMEOUT_MS);
        if s2 != 0 {
            self.transfer_complete = true;
            return Err(Error::protocol(format!("写入收尾状态异常：{}", Self::status_text(s2))));
        }
        // 可选下载动作：部分 DA 不支持该控制命令，失败不应把已完成的写入判死。
        if let Err(e) = self.send_dev_ctrl(XCmd::CcOptionalDownloadAct, &[]) {
            self.log(
                "warning",
                format!("可选下载动作失败（写入本身已完成）：{}", e.message),
            );
        }
        self.transfer_complete = true;
        Ok(())
    }

    /// 连续内存读回（限制 ~2 GiB；真机 GPT 一类小读取用）。
    /// 大分区必须走 read_to_device。
    pub fn read_data(
        &mut self,
        addr: u64,
        size: u64,
        storage: DaStorage,
        part_type: u32,
    ) -> Result<Vec<u8>> {
        if size > i32::MAX as u64 - 512 {
            // 旧接口需要连续内存；大分区必须走 read_to_device。
            return Err(Error::invalid_input("读回目标过大，请使用流式接口 read_to_device"));
        }
        let mut buffer = Vec::with_capacity(size as usize);
        self.read_to_device(addr, size, storage, part_type, &mut buffer)?;
        Ok(buffer)
    }

    /// 读回 `size` 字节到 destination。地址与长度均须按 512 字节对齐。
    pub fn read_to_device(
        &mut self,
        addr: u64,
        size: u64,
        storage: DaStorage,
        part_type: u32,
        destination: &mut dyn Write,
    ) -> Result<()> {
        if !self.usable {
            return Err(Error::protocol("DA 会话未打开或已失效，请重新连接"));
        }
        if self.cancelled() {
            return Err(Error::cancelled());
        }
        valid_storage_range(addr, size)?;

        let result = self.read_to_device_inner(addr, size, storage, part_type, destination);
        if result.is_err() && !self.transfer_complete {
            // StorageTransfer 语义：命令已开始但未完整收尾 → 帧边界不可信。
            self.usable = false;
        }
        self.transfer_complete = false;
        result
    }

    fn read_to_device_inner(
        &mut self,
        addr: u64,
        size: u64,
        storage: DaStorage,
        part_type: u32,
        destination: &mut dyn Write,
    ) -> Result<()> {
        // 🔴 「DA **干净拒绝**」与「帧边界失步」区分开：
        //    DA 回了一个状态包（status != 0）说明它**完整地处理并应答了**这条命令，
        //    流里没有残留半帧，帧边界仍然完好 —— 此时把会话判死，只会让用户为一个
        //    可恢复的错误（比如存储类型选错）去拔插设备。
        //    真正必须毒化的是「读不完整 / magic 不对 / 写失败」这类会让主机与设备
        //    对帧边界产生分歧的情况，它们都通过 transfer_complete 保持 false。
        let clean_reject = |session: &mut Self| {
            session.transfer_complete = true;
        };

        self.xsend_cmd(XCmd::ReadData)?;
        let s1 = self.status(FRAME_TIMEOUT_MS);
        if s1 != 0 {
            clean_reject(self);
            return Err(Error::protocol(format!("READ_DATA 被拒：{}", Self::status_text(s1))));
        }
        let param = storage_param(storage, part_type, addr, size);
        match self.send_param(&[&param]) {
            Ok(true) => {}
            // 🔴 DA 完整回了一个非 0 status 再拒绝参数 = 帧边界完好。
            Ok(false) => {
                clean_reject(self);
                return Err(Error::protocol("READ_DATA 参数被拒（DA 干净拒绝）"));
            }
            Err(e) => return Err(e),
        }
        let s2 = self.status(FRAME_TIMEOUT_MS);
        if s2 != 0 {
            clean_reject(self);
            return Err(Error::protocol(format!("READ_DATA 就绪状态异常：{}", Self::status_text(s2))));
        }

        let packet = self.read_packet.clamp(512, K_MAX_PACKET);
        let mut remaining = size;
        while remaining > 0 {
            if self.cancelled() {
                return Err(Error::cancelled());
            }

            let header = {
                let mut tp = lock_transport(&self.tp);
                tp.read_exact(K_XFLASH_PACKET_HEADER_LEN, FRAME_TIMEOUT_MS)?
            };
            if header.len() != K_XFLASH_PACKET_HEADER_LEN {
                return Err(Error::timeout("读回数据包头超时"));
            }
            if rd_le32(&header[..4]) != K_XFLASH_MAGIC {
                return Err(Error::protocol(format!(
                    "读回数据包 magic 不对（0x{:08X}）",
                    rd_le32(&header[..4])
                )));
            }
            let payload_len = rd_le32(&header[8..12]);

            // 长度 2/4 是状态而不是数据；提前状态（即使为 0）不能算成功。
            if payload_len <= 4 || payload_len > K_MAX_PACKET || payload_len as u64 > remaining {
                return Err(Error::protocol(format!(
                    "读回包长度异常或提前结束（{payload_len}，尚需 {remaining}）"
                )));
            }
            let mut received = 0u32;
            while received < payload_len {
                if self.cancelled() {
                    return Err(Error::cancelled());
                }
                let want = packet.min(payload_len - received) as usize;
                let part = {
                    let mut tp = lock_transport(&self.tp);
                    tp.read_exact(want, DATA_TIMEOUT_MS)?
                };
                if part.len() != want {
                    return Err(Error::timeout(format!(
                        "读回数据不完整（{}/{}）",
                        part.len(),
                        want
                    )));
                }
                destination.write_all(&part).map_err(|e| {
                    Error::io(format!("读回目标短写或写入失败：{e}"))
                })?;
                received += want as u32;
                remaining -= want as u64;
                self.report(size - remaining, size);
            }
            // 本块确认（不读状态，参考实现 rstatus=False）。
            self.send_flow_packet(&le_u32(0))?;
        }

        // 恰好收齐数据仍须收到完整的成功状态；额外数据不能冒充尾状态。
        if self.cancelled() {
            return Err(Error::cancelled());
        }
        let tail_header = {
            let mut tp = lock_transport(&self.tp);
            tp.read_exact(K_XFLASH_PACKET_HEADER_LEN, FRAME_TIMEOUT_MS)?
        };
        if tail_header.len() != K_XFLASH_PACKET_HEADER_LEN
            || rd_le32(&tail_header[..4]) != K_XFLASH_MAGIC
        {
            return Err(Error::protocol("读取收尾状态包头丢失或无效"));
        }
        let tail_len = rd_le32(&tail_header[8..12]);
        if tail_len != 2 && tail_len != 4 {
            return Err(Error::protocol(format!("读取收尾状态长度异常（{tail_len}）")));
        }
        let tail = {
            let mut tp = lock_transport(&self.tp);
            tp.read_exact(tail_len as usize, FRAME_TIMEOUT_MS)?
        };
        if tail.len() != tail_len as usize {
            return Err(Error::timeout("读取收尾状态不完整"));
        }
        let value = if tail_len == 2 {
            rd_le16(&tail) as u32
        } else {
            rd_le32(&tail)
        };
        if value != 0 {
            return Err(Error::protocol(format!("读取收尾状态非 0（{value}）")));
        }
        self.transfer_complete = true;
        Ok(())
    }

    pub fn format(
        &mut self,
        addr: u64,
        size: u64,
        storage: DaStorage,
        part_type: u32,
    ) -> Result<()> {
        if !self.usable {
            return Err(Error::protocol("DA 会话未打开或已失效，请重新连接"));
        }
        if self.cancelled() {
            return Err(Error::cancelled());
        }
        valid_storage_range(addr, size)?;

        let result = self.format_inner(addr, size, storage, part_type);
        if result.is_err() && !self.transfer_complete {
            self.usable = false;
        }
        self.transfer_complete = false;
        result
    }

    fn format_inner(&mut self, addr: u64, size: u64, storage: DaStorage, part_type: u32) -> Result<()> {
        self.xsend_cmd(XCmd::Format)?;
        let mut st = self.status(FRAME_TIMEOUT_MS);
        if st != 0 {
            self.transfer_complete = true;
            return Err(Error::protocol(format!("FORMAT 被拒：{}", Self::status_text(st))));
        }
        let param = storage_param(storage, part_type, addr, size);
        match self.send_param(&[&param]) {
            Ok(true) => {}
            Ok(false) => {
                self.transfer_complete = true;
                return Err(Error::protocol("FORMAT 参数被拒"));
            }
            Err(e) => return Err(e),
        }

        st = self.status(FRAME_TIMEOUT_MS);
        let mut rounds = 0usize;
        while st as u32 == K_XFLASH_STATUS_CONTINUE && rounds < K_MAX_CONTINUE_ROUNDS {
            rounds += 1;
            if self.cancelled() {
                return Err(Error::cancelled());
            }
            // 设备给的下一步等待毫秒数
            let delay = self.status(FRAME_TIMEOUT_MS);
            if delay < 0 || delay >= 60_000 {
                return Err(Error::protocol("FORMAT 等待时间状态异常"));
            }
            let mut waited = 0i64;
            while waited < delay {
                if self.cancelled() {
                    return Err(Error::cancelled());
                }
                let step = (delay - waited).min(100);
                std::thread::sleep(Duration::from_millis(step as u64));
                waited += step;
            }
            self.ack()?;
            st = self.status(FRAME_TIMEOUT_MS);
        }
        if st as u32 == K_XFLASH_STATUS_COMPLETE && !self.cancelled() {
            self.report(size, size);
            self.transfer_complete = true;
            self.log("success", format!("擦除完成（0x{addr:08X}，{size} 字节）"));
            return Ok(());
        }
        // 收到完整状态包但结果非 COMPLETE = 干净拒绝/设备明确失败，帧边界仍可信。
        if !self.cancelled() {
            self.transfer_complete = true;
        }
        Err(Error::protocol(format!("FORMAT 未完成：{}", Self::status_text(st))))
    }

    pub fn shutdown(&self) -> Result<()> {
        self.xsend_cmd(XCmd::Shutdown)?;
        if self.status(FRAME_TIMEOUT_MS) != 0 {
            return Err(Error::protocol("SHUTDOWN 状态非 0"));
        }
        // <IIIIIIII hasflags, enablewdt, async_mode, bootmode, dl_bit, dont_resetrtc, leaveusb, 0
        // （本实现全默认：0）
        let param = [0u8; 32];
        self.send_flow_packet(&param)?;
        if self.status(FRAME_TIMEOUT_MS) != 0 {
            return Err(Error::protocol("SHUTDOWN 参数被拒"));
        }
        Ok(())
    }
}

/// 发一条"设备控制"查询并**完整消费**它的应答（含数据包），成败都不打 error 级日志。
///
/// 线序与 send_dev_ctrl(param 为空) 逐字节一致：
///   DEVICE_CTRL → status → 子命令 → status → 数据包 → status
/// 🔴 少读任何一帧都会让后续帧错位：探测用的 GET_UFS_INFO / GET_EMMC_INFO 在多数
///    DA 上根本没实现，"读到一半就返回"会把整条会话的帧边界弄坏。
/// 🔴 这条路径**不碰**存储传输：探测失败只表示"问不出来"，
///    绝不能把会话置不可用 —— 否则用户为了问一句存储类型就得重引导 DA（几分钟）。
fn query_dev_ctrl_quiet(session: &XflashSession, cmd: XCmd) -> Result<()> {
    let name = match cmd {
        XCmd::GetUfsInfo => "GET_UFS_INFO",
        _ => "GET_EMMC_INFO",
    };
    if !session.xsend_cmd(XCmd::DeviceCtrl).is_ok() {
        return Err(Error::protocol(format!("{name}：DEVICE_CTRL 发送失败")));
    }
    if session.status(FRAME_TIMEOUT_MS) != 0 {
        return Err(Error::protocol(format!("{name}：DEVICE_CTRL 状态非 0")));
    }
    if !session.xsend_cmd(cmd).is_ok() {
        return Err(Error::protocol(format!("{name}：命令发送失败")));
    }
    if session.status(FRAME_TIMEOUT_MS) != 0 {
        return Err(Error::protocol(format!("{name}：命令被拒（该 DA 未实现）")));
    }
    session
        .xread(FRAME_TIMEOUT_MS)
        .map_err(|_| Error::protocol(format!("{name}：应答数据包读取失败")))?;
    if session.status(FRAME_TIMEOUT_MS) != 0 {
        return Err(Error::protocol(format!("{name}：收尾状态非 0")));
    }
    Ok(())
}

/// 试读反证：先试 UFS 再试 eMMC，用一个 512 字节的 LBA0 读来判定存储类型。
/// 成功返回 Ok(storage)；两次都失败返回 Err（错误信息列出两次失败的原因）。
/// 🔴 前提：`read_to_device` 在「DA 干净拒绝」时不毒化会话 —— 否则第二次尝试无效。
pub fn detect_storage_by_read(session: &mut XflashSession) -> Result<StorageType> {
    if !session.is_usable() {
        return Err(Error::protocol("试读判定：DA 会话未打开或已失效"));
    }

    // 试读长度只用 512 字节：LBA0 是否可达与内容无关，读一个扇区就能反证
    // parttype 对不对，且不给设备任何负担。
    const PROBE_BYTES: u64 = 512;

    // 顺序：先 UFS 再 eMMC。选这个顺序是因为 UFS 机型更多、且 eMMC 的 parttype=8
    // 在部分 DA 上会被当作"未知分区"而静默返回 0 长度数据（下面另有长度校验）。
    struct Attempt {
        storage: DaStorage,
        part_type: u32,
        ty: StorageType,
        label: &'static str,
    }
    let attempts = [
        Attempt { storage: DaStorage::Ufs, part_type: UfsPartitionType::User as u32, ty: StorageType::Ufs, label: "UFS" },
        Attempt { storage: DaStorage::Emmc, part_type: crate::types::EmmcPartitionType::User as u32, ty: StorageType::Emmc, label: "eMMC" },
    ];

    let mut failures = Vec::with_capacity(attempts.len());
    for attempt in &attempts {
        let outcome = session.read_data(0, PROBE_BYTES, attempt.storage, attempt.part_type);
        match outcome {
            Ok(probe) if probe.len() == PROBE_BYTES as usize => return Ok(attempt.ty),
            Ok(probe) => failures.push(format!("{}: 只读到 {} 字节", attempt.label, probe.len())),
            Err(e) => failures.push(format!("{}: {}", attempt.label, e.message)),
        }
        // 🔴 关键不变量：走到这里说明上一条 READ_DATA 已经"结束"了。
        //    · 如果失败是 DA 干净拒绝，会话仍可用，下一轮能正常发命令；
        //    · 如果是帧边界失步，会话已被置为不可用，下一轮 read_data 会立刻
        //      返回"会话已失效" —— 也不算白试。
        if !session.is_usable() {
            break;
        }
    }

    Err(Error::protocol(format!("试读判定失败（{}）", failures.join("；"))))
}

/// 判定「读分区表该用哪个存储类型」。四种情形，按顺序：
///   ① requested 不是 None（UI 下拉框给了明确值）→ 直接用它，**不发任何探测命令**，
///      也不让探测结果覆盖用户的选择；
///   ② requested == None 且 DA 能回答 GET_UFS_INFO / GET_EMMC_INFO → 用探测值；
///   ③ 探测不出来 → **试读反证**：先用 UFS 的 USER parttype 读 512 字节 LBA0，
///      被拒再换 eMMC 的。UFS 的 USER parttype=3、eMMC 的是 8，猜错时 DA 会
///      干净地拒绝 READ_DATA —— 而「干净拒绝」**不再毒化会话**，第二次尝试仍然发得出去；
///   ④ 两次试读都失败 → 返回 Err，message 给可操作指示（去「存储」手动选后重试）。
///      🔴 绝不静默猜 eMMC。
pub fn resolve_read_storage(
    session: Option<&mut XflashSession>,
    requested: StorageType,
) -> Result<StorageType> {
    // ① UI 给了明确值：权威，连探测都不发。
    if requested != StorageType::None {
        return Ok(requested);
    }

    // ② 问 DA。probe_storage_type 只发查询命令、不碰存储传输，
    //    失败不会把会话置不可用 —— 所以"探测失败"是可以安全重试的。
    let session = match session {
        Some(session) => session,
        None => {
            return Err(Error::invalid_input(
                "未知存储类型，且当前没有可用的 DA 会话可用于探测；请在「存储」里手动选择 UFS 或 eMMC 后重试",
            ))
        }
    };
    let mut probe_error = match session.probe_storage_type() {
        Ok(probed) if probed != StorageType::None => return Ok(probed),
        Ok(_) => "DA 未应答存储类型查询".to_string(),
        Err(e) => e.message,
    };

    // ③ 探测不出来 → **试读反证**（先 UFS 再 eMMC）。
    if session.is_usable() {
        match detect_storage_by_read(session) {
            Ok(detected) => return Ok(detected),
            Err(e) => {
                if !probe_error.is_empty() {
                    probe_error.push('；');
                }
                probe_error.push_str(&e.message);
            }
        }
    }

    // ④ 还是判不出来：把选择权交回去，并说清"直接重试即可"，
    //    免得用户以为设备坏了要去拔插。
    let detail = if probe_error.trim().is_empty() {
        "DA 未应答存储类型查询".to_string()
    } else {
        probe_error.trim().to_string()
    };
    Err(Error::protocol(format!(
        "无法自动判定设备存储类型（{detail}）。为避免猜错，本次不读取：请在「存储」下拉框里选择 UFS 或 eMMC，再直接点「读分区表」重试 —— 会话仍然可用，无需重新连接"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::{MockTransport, shared_transport};
    use kun_core::ErrorKind;

    fn status_frame(value: u32) -> Vec<u8> {
        let mut out = Vec::with_capacity(16);
        out.extend_from_slice(&K_XFLASH_MAGIC.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&4u32.to_le_bytes());
        out.extend_from_slice(&value.to_le_bytes());
        out
    }

    fn data_frame(payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(12 + payload.len());
        out.extend_from_slice(&K_XFLASH_MAGIC.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn storage_param_layout() {
        let param = storage_param(DaStorage::Ufs, 3, 0x1000, 0x80000);
        assert_eq!(param.len(), 56);
        assert_eq!(rd_le32(&param[..4]), 0x30); // DaStorage::Ufs
        assert_eq!(rd_le32(&param[4..8]), 3);
        assert_eq!(u64::from_le_bytes(param[8..16].try_into().unwrap()), 0x1000);
        assert_eq!(u64::from_le_bytes(param[16..24].try_into().unwrap()), 0x80000);
        assert!(param[24..].iter().all(|b| *b == 0)); // NandExtension 全零
    }

    #[test]
    fn read_data_happy_path() {
        let payload = vec![0xABu8; 1024];
        let mut script = Vec::new();
        script.extend_from_slice(&status_frame(0)); // READ_DATA echo status
        script.extend_from_slice(&status_frame(0)); // storage param status
        script.extend_from_slice(&status_frame(0)); // ready status (s2)
        script.extend_from_slice(&data_frame(&payload)); // one data packet
        script.extend_from_slice(&status_frame(0)); // hmm: tail status header+payload
        // 实际：尾状态是 12 字节头 + 4 字节状态，上面的 status_frame(0) 正是这个
        let mock = MockTransport::with_rx(&script);
        let shared = shared_transport(mock);
        let mut session = XflashSession::new(shared);
        let data = session.read_data(0, 1024, DaStorage::Ufs, 3).unwrap();
        assert_eq!(data, payload);
        assert!(session.is_usable());
    }

    #[test]
    fn read_data_clean_reject_keeps_session_usable() {
        let mut script = Vec::new();
        script.extend_from_slice(&status_frame(0)); // READ_DATA echo status
        script.extend_from_slice(&status_frame(0xC0010004)); // send_param → DA 干净拒绝
        let mock = MockTransport::with_rx(&script);
        let shared = shared_transport(mock);
        let mut session = XflashSession::new(shared);
        let err = session.read_data(0, 512, DaStorage::Ufs, 0).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Protocol);
        assert!(session.is_usable(), "DA 干净拒绝不得毒化会话");
    }

    #[test]
    fn read_data_garbage_packet_poisons_session() {
        let mut script = Vec::new();
        script.extend_from_slice(&status_frame(0));
        script.extend_from_slice(&status_frame(0));
        script.extend_from_slice(&status_frame(0));
        script.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF, 0, 0, 0, 0, 0x04, 0, 0, 0]); // bad magic
        let mock = MockTransport::with_rx(&script);
        let shared = shared_transport(mock);
        let mut session = XflashSession::new(shared);
        let err = session.read_data(0, 512, DaStorage::Ufs, 3).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Protocol);
        assert!(!session.is_usable());
    }

    #[test]
    fn write_data_pads_to_sector_with_zeroes() {
        let image = vec![0x7Fu8; 1000]; // 1000 字节 → 末扇区补到 1024
        let mut script = Vec::new();
        script.extend_from_slice(&status_frame(0)); // s1: WRITE_DATA
        script.extend_from_slice(&status_frame(0)); // ② storage param
        script.extend_from_slice(&status_frame(0)); // ③ 三个 param（0/checksum/数据块）之后的状态
        script.extend_from_slice(&status_frame(0)); // ④ s2 收尾
        script.extend_from_slice(&status_frame(0)); // ⑤ DEVICE_CTRL
        script.extend_from_slice(&status_frame(0)); // ⑥ CC_OPTIONAL_DOWNLOAD_ACT
        script.extend_from_slice(&data_frame(b"ok")); // send_dev_ctrl 空参 → xread 数据包
        let mock = MockTransport::with_rx(&script);
        let handle = mock.clone();
        let shared = shared_transport(mock);
        let mut session = XflashSession::new(shared);
        session.write_data(0, DaStorage::Emmc, 8, &image).unwrap();
        let tx = handle.written();

        // 找到 size=1024 的 param 包（12 字节头 + 1024 字节数据）
        let mut offset = 0usize;
        let mut payloads: Vec<&[u8]> = Vec::new();
        while offset + K_XFLASH_PACKET_HEADER_LEN <= tx.len() {
            let len = rd_le32(&tx[offset + 8..offset + 12]) as usize;
            let end = offset + K_XFLASH_PACKET_HEADER_LEN + len;
            if end > tx.len() {
                break;
            }
            payloads.push(&tx[offset + 12..end]);
            offset = end;
        }
        // 最后一个 1024 字节 payload = 补齐后的镜像
        let chunk_payload = payloads
            .iter()
            .copied()
            .find(|p| p.len() == 1024)
            .expect("找不到 1024 字节数据块");
        assert_eq!(&chunk_payload[..1000], &image[..]);
        assert!(chunk_payload[1000..].iter().all(|b| *b == 0));
        // 块校验和 = 全部字节之和 & 0xFFFF
        let expect_checksum: u32 = chunk_payload.iter().map(|b| *b as u32).sum::<u32>() & 0xFFFF;
        assert!(
            payloads.iter().any(|p| p.len() == 4 && rd_le32(p) == expect_checksum),
            "找不到正确的块校验和 param"
        );
    }

    #[test]
    fn get_packet_length_parses_two_le_u32() {
        let mut script = Vec::new();
        script.extend_from_slice(&status_frame(0)); // DEVICE_CTRL
        script.extend_from_slice(&status_frame(0)); // GET_PACKET_LENGTH
        let mut data = Vec::new();
        data.extend_from_slice(&0x0000_1000u32.to_le_bytes());
        data.extend_from_slice(&0x0000_2000u32.to_le_bytes());
        script.extend_from_slice(&data_frame(&data)); // xread payload
        script.extend_from_slice(&status_frame(0)); // get_packet_length 后的 status()
        let mock = MockTransport::with_rx(&script);
        let shared = shared_transport(mock);
        let session = XflashSession::new(shared);
        let (w, r) = session.get_packet_length().unwrap();
        assert_eq!(w, 0x1000);
        assert_eq!(r, 0x2000);
    }

    #[test]
    fn sla_enabled_status_reads_all_bytes_le() {
        let mut script = Vec::new();
        script.extend_from_slice(&status_frame(0));
        script.extend_from_slice(&status_frame(0));
        script.extend_from_slice(&data_frame(&[0x01])); // value = 1 → enabled
        script.extend_from_slice(&status_frame(0));
        let mock = MockTransport::with_rx(&script);
        let shared = shared_transport(mock);
        let session = XflashSession::new(shared);
        assert!(session.sla_enabled_status().unwrap());
    }

    #[test]
    fn probe_storage_type_ufs_answered_by_da() {
        let mut script = Vec::new();
        script.extend_from_slice(&status_frame(0)); // DEVICE_CTRL
        script.extend_from_slice(&status_frame(0)); // GET_UFS_INFO
        script.extend_from_slice(&data_frame(b"ufs info\0")); // 应答数据包（内容用不上，但必须吃掉）
        script.extend_from_slice(&status_frame(0)); // 收尾状态
        let mock = MockTransport::with_rx(&script);
        let shared = shared_transport(mock);
        let session = XflashSession::new(shared);
        assert_eq!(session.probe_storage_type().unwrap(), StorageType::Ufs);
    }

    #[test]
    fn probe_storage_type_ufs_rejected_then_emmc() {
        let mut script = Vec::new();
        // UFS 探测：该 DA 未实现 GET_UFS_INFO → 命令状态非 0
        script.extend_from_slice(&status_frame(0)); // DEVICE_CTRL
        script.extend_from_slice(&status_frame(0xC0010004)); // GET_UFS_INFO 被拒
        // eMMC 探测：成功
        script.extend_from_slice(&status_frame(0)); // DEVICE_CTRL
        script.extend_from_slice(&status_frame(0)); // GET_EMMC_INFO
        script.extend_from_slice(&data_frame(b"emmc info\0"));
        script.extend_from_slice(&status_frame(0)); // 收尾状态
        let mock = MockTransport::with_rx(&script);
        let shared = shared_transport(mock);
        let session = XflashSession::new(shared);
        assert_eq!(session.probe_storage_type().unwrap(), StorageType::Emmc);
        // 两次探测都没触碰存储传输 —— 会话仍然可用
        assert!(session.is_usable());
    }

    #[test]
    fn format_continue_then_complete() {
        let mut script = Vec::new();
        script.extend_from_slice(&status_frame(0)); // FORMAT echo status
        script.extend_from_slice(&status_frame(0)); // storage param status
        script.extend_from_slice(&status_frame(K_XFLASH_STATUS_CONTINUE)); // 进度轮询 1
        script.extend_from_slice(&status_frame(1)); // delay = 1ms（毫无压力）
        script.extend_from_slice(&status_frame(0)); // ack 后的 status() == 0
        script.extend_from_slice(&status_frame(K_XFLASH_STATUS_COMPLETE)); // 完成
        let mock = MockTransport::with_rx(&script);
        let shared = shared_transport(mock);
        let mut session = XflashSession::new(shared);
        session.format(0, 512, DaStorage::Emmc, 8).unwrap();
        assert!(session.is_usable());
    }

    #[test]
    fn resolve_read_storage_prefers_user_choice_without_io() {
        // requested 不是 None → 直接返回，不需要任何会话
        let got = resolve_read_storage(None, StorageType::Ufs).unwrap();
        assert_eq!(got, StorageType::Ufs);
    }

    #[test]
    fn resolve_read_storage_without_session_is_explicit_error() {
        let err = resolve_read_storage(None, StorageType::None).unwrap_err();
        assert_eq!(err.kind, ErrorKind::InvalidInput);
    }
}
