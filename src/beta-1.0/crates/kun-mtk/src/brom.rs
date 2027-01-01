//! `brom` — BROM（Boot ROM）会话（对应 C++ 的 `MtkBrom.h/.cpp`）。
//!
//! 线格式（**回显式**，来源：mtkclient Port.run_handshake / mtk_preloader.py）：
//!   · 握手：host 逐字节发 `A0 0A 50 05` → device 逐字节回 `~b & 0xFF`；
//!   · 每条命令：发命令字节 → 读回**同一字节**做确认（echo）；
//!   · 多字节字段一律**大端**（">I" 地址/长度，">H" 状态）；
//!   · 命令完成后再读 u16 大端状态：> 0xFF 表示错误码（0x1D0D = 需要 SLA）。
//!
//! 用途：识别芯片（GET_HW_CODE）→ 上传并跳转 DA（SEND_DA/JUMP_DA）→
//!       此后一切存储读写都交给 DA（见 [`crate::xflash`]）。
//!       BROM 自带的 READ32/WRITE32 是**内存**读写，不作用于 eMMC/UFS 分区。

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use kun_core::{Error, ErrorKind, Result};

use crate::transport::{SharedTransport, lock_transport};
use crate::types::{
    BromCmd, K_BROM_HANDSHAKE_BYTES, K_BROM_HANDSHAKE_LEN, K_DA_READY_BYTE, K_STATUS_SLA_REQUIRED,
    LogFn,
};

// 超时预算：BROM 口是 CDC 链路，字节级等待都在毫秒量级。
const ECHO_TIMEOUT_MS: u64 = 250; // 单个回显字节
const CMD_TIMEOUT_MS: u64 = 800; // 命令应答（参考实现里 sleep(0.05) 后即读）
const STATUS_TIMEOUT_MS: u64 = 1500; // 命令状态字
const UPLOAD_TAIL_TIMEOUT_MS: u64 = 20000; // 上传大镜像后的 (checksum,status)

const HANDSHAKE_ATTEMPTS: u32 = 20;
const HANDSHAKE_RETRY_DELAY: Duration = Duration::from_millis(50);
const UPLOAD_TAIL_DELAY: Duration = Duration::from_millis(120);
const JUMP_DA_SETTLE_DELAY: Duration = Duration::from_millis(100);

fn be32(value: u32) -> [u8; 4] {
    value.to_be_bytes()
}

fn read_be16(bytes: &[u8]) -> u16 {
    u16::from_be_bytes([bytes[0], bytes[1]])
}

fn read_be32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

/// BROM 会话。`transport` 以 [`SharedTransport`] 形式传入：
///   · 调用方（device_session）保留一份，DA 会话再克隆一份用于 DA 通道；
///   · 「替换 COM 口」= 再调一次 [`BromSession::replace_transport`]（JUMP_DA 后
///     设备以 PID 0x2001 重新枚举，Windows 下 COM 口号常常会变）。
pub struct BromSession {
    tp: SharedTransport,
    cancel: Option<Arc<AtomicBool>>,
    log_fn: Option<LogFn>,
    retry_delay: Duration,
}

impl BromSession {
    pub fn new(transport: SharedTransport) -> Self {
        Self { tp: transport, cancel: None, log_fn: None, retry_delay: HANDSHAKE_RETRY_DELAY }
    }

    /// 共享取消信号（`Arc<AtomicBool>`）。协议长循环里轮询。
    pub fn set_cancel_fn(&mut self, cancel: Arc<AtomicBool>) {
        self.cancel = Some(cancel);
    }

    /// 设置日志回调：(level, message)，level ∈ info/success/warning/error。
    pub fn set_log_fn(&mut self, log: LogFn) {
        self.log_fn = Some(log);
    }

    /// 握手重试间隔（缺省 50ms）。仅测试与特殊环境调优用。
    #[doc(hidden)]
    pub fn set_retry_delay(&mut self, delay: Duration) {
        self.retry_delay = delay;
    }

    /// 供 DA 会话共享同一通道（device_session 换口后重建 DA 会话）。
    pub fn transport(&self) -> SharedTransport {
        Arc::clone(&self.tp)
    }

    /// JUMP_DA 后设备重新枚举：换掉底层通道（旧通道随引用计数归零而关闭）。
    pub fn replace_transport(&mut self, transport: SharedTransport) {
        self.tp = transport;
    }

    pub fn is_open(&self) -> bool {
        lock_transport(&self.tp).is_open()
    }

    fn cancelled(&self) -> bool {
        self.cancel.as_ref().is_some_and(|c| c.load(Ordering::Acquire))
    }

    fn log(&self, level: &str, message: impl AsRef<str>) {
        if let Some(log) = &self.log_fn {
            log(level, message.as_ref());
        }
    }

    // ── 线原语 ──────────────────────────────────────────────────────────────

    fn echo(&self, data: &[u8]) -> Result<()> {
        {
            let mut tp = lock_transport(&self.tp);
            tp.write_all(data)?;
        }
        let back = {
            let mut tp = lock_transport(&self.tp);
            tp.read_exact(data.len(), ECHO_TIMEOUT_MS)?
        };
        if back != data {
            return Err(Error::protocol(format!(
                "回显不一致：发送 {:02X?}，收到 {:02X?}",
                data, back
            )));
        }
        Ok(())
    }

    fn echo_u32(&self, value: u32) -> Result<()> {
        self.echo(&be32(value))
    }

    fn read_word(&self, timeout_ms: u64) -> Result<u16> {
        let raw = {
            let mut tp = lock_transport(&self.tp);
            tp.read_exact(2, timeout_ms)?
        };
        if raw.len() != 2 {
            return Err(Error::timeout(format!("未收到 2 字节状态字（收到 {} 字节）", raw.len())));
        }
        Ok(read_be16(&raw))
    }

    fn read_dwords(&self, count: usize, timeout_ms: u64) -> Result<Vec<u32>> {
        if count == 0 {
            return Ok(Vec::new());
        }
        let raw = {
            let mut tp = lock_transport(&self.tp);
            tp.read_exact(4 * count, timeout_ms)?
        };
        if raw.len() != 4 * count {
            return Err(Error::timeout(format!(
                "DWORDs 读取不完整（{}/{} 字节）",
                raw.len(),
                4 * count
            )));
        }
        Ok((0..count).map(|i| read_be32(&raw[i * 4..i * 4 + 4])).collect())
    }

    // ── 握手 ────────────────────────────────────────────────────────────────

    /// 握手（回显式）。设备上电异步，内部多轮重试，总时长约 5s。
    pub fn handshake(&self) -> Result<()> {
        self.handshake_with_wake(false)
    }

    /// Preloader / 非标准 BROM 端口握手：先发一个 `0xA0` 唤醒字节，再走标准回显序列。
    /// 对齐 mtkclient `Port.run_handshake()`：PID 不在 BROM 列表（如 Dimensity 1200
    /// 的 Preloader 0x2000）时先 `ep_out(b"\xa0")`，否则设备收不到后续引导序列。
    pub fn handshake_preloader_wake(&self) -> Result<()> {
        self.handshake_with_wake(true)
    }

    fn handshake_with_wake(&self, wake_preloader: bool) -> Result<()> {
        if !self.is_open() {
            return Err(Error::transport("会话未打开"));
        }
        if wake_preloader {
            let mut tp = lock_transport(&self.tp);
            tp.write_all(&[0xA0])?;
            drop(tp);
            self.log("info", "Preloader 端口：已发送唤醒字节 0xA0");
        }

        for attempt in 1..=HANDSHAKE_ATTEMPTS {
            if self.cancelled() {
                return Err(Error::cancelled());
            }
            {
                // 丢掉上一轮的残字节，否则会被当成新一轮的回显
                let mut tp = lock_transport(&self.tp);
                tp.clear();
            }

            let mut matched = 0usize;
            let mut transport_dead = false;
            while matched < K_BROM_HANDSHAKE_LEN {
                let byte = K_BROM_HANDSHAKE_BYTES[matched];
                {
                    let mut tp = lock_transport(&self.tp);
                    if let Err(e) = tp.write_all(&[byte]) {
                        if e.is(ErrorKind::Transport) || e.is(ErrorKind::Unsupported) {
                            transport_dead = true;
                            break;
                        }
                        return Err(e);
                    }
                }
                let back = {
                    let mut tp = lock_transport(&self.tp);
                    tp.read_exact(1, ECHO_TIMEOUT_MS)?
                };
                if back.len() == 1 && back[0] == !byte {
                    matched += 1;
                } else if back.is_empty() {
                    // 一个字节都没回来 → 本轮到此为止（参考实现在这里是无限自旋）
                    break;
                } else {
                    // 回来但不是取反值 → 对齐错了，从第一个字节重来
                    matched = 0;
                }
            }

            if matched == K_BROM_HANDSHAKE_LEN {
                self.log(
                    "success",
                    format!("BROM 握手成功（回显 A0 0A 50 05，第 {attempt} 次尝试）"),
                );
                return Ok(());
            }
            if transport_dead {
                return Err(Error::transport("写入失败：设备不可达"));
            }
            std::thread::sleep(self.retry_delay);
        }

        self.log("error", format!("BROM 握手超时（{HANDSHAKE_ATTEMPTS} 轮无有效回显）"));
        Err(Error::timeout(
            "BROM 握手超时。请确认：① 设备已关机后按住音量键插入 USB 进入 BROM/9008 模式；\
             ② 已安装 MTK USB 驱动（设备管理器无感叹号）；③ 选择的端口号正确、且未被其他工具占用。",
        ))
    }

    // ── 芯片识别 ────────────────────────────────────────────────────────────

    /// GET_TARGET_CONFIG（0xD8）：**只读**目标配置位 —— 确认设备是否要求
    /// SBC / SLA / DAA 等安全签名前置。
    ///
    /// 位定义（bit0..bit7）：0x01 SBC / 0x02 SLA / 0x04 DAA / 0x08 EPP /
    /// 0x10 CERT / 0x20 MEMREAD / 0x40 MEMWRITE / 0x80 CMD_C8。
    ///
    /// 纯只读诊断：失败不会阻断刷机（老 BROM 可能不支持此命令），调用方必须
    /// 按"仅供日志参考"处理。返回 (target_config, status)。
    pub fn get_target_config(&self) -> Result<(u32, u16)> {
        if !self.is_open() {
            return Err(Error::transport("目标配置读取：BROM 会话未打开"));
        }
        // 协议事实（只读诊断）：echo(0xD8) → 大端 4 字节配置位 + 大端 2 字节状态。
        self.echo(&[BromCmd::GetTargetConfig.value()]).map_err(|e| {
            Error::protocol(format!("目标配置读取：设备未应答 0xD8（该命令可能不被此固件支持）：{e}"))
        })?;
        let payload = {
            let mut tp = lock_transport(&self.tp);
            tp.read_exact(6, CMD_TIMEOUT_MS)?
        };
        if payload.len() != 6 {
            return Err(Error::protocol(format!(
                "目标配置应答不完整（{}/6 字节）—— 帧边界不可信，本次诊断放弃",
                payload.len()
            )));
        }
        let cfg = read_be32(&payload[..4]);
        let st = read_be16(&payload[4..6]);
        if st != 0 {
            return Err(Error::protocol(format!("目标配置读取返回非零状态：0x{st:04X}")));
        }
        self.log("info", format!("目标配置 = 0x{cfg:08X}"));
        Ok((cfg, st))
    }

    /// GET_HW_CODE：UsbCmd(0xFD, 4) → 前 2 字节大端 = hw code。
    pub fn get_hw_code(&self) -> Result<u16> {
        if !self.is_open() {
            return Err(Error::transport("会话未打开"));
        }
        // UsbCmd(0xFD, 4)：写命令 → 读回同字节 → 读 4 字节应答。
        {
            let mut tp = lock_transport(&self.tp);
            if let Err(e) = tp.write_all(&[BromCmd::GetHwCode.value()]) {
                return Err(Error::transport(format!("发送 GET_HW_CODE 失败：{e}")));
            }
        }
        let ack = {
            let mut tp = lock_transport(&self.tp);
            tp.read_exact(1, CMD_TIMEOUT_MS)?
        };
        if ack.len() != 1 || ack[0] != BromCmd::GetHwCode.value() {
            return Err(Error::protocol(format!(
                "GET_HW_CODE 未被确认（回显 {}）",
                if ack.is_empty() { "空".to_string() } else { format!("0x{:02X}", ack[0]) }
            )));
        }
        let payload = {
            let mut tp = lock_transport(&self.tp);
            tp.read_exact(4, CMD_TIMEOUT_MS)?
        };
        if payload.len() != 4 {
            // 0/4 通常不是「读慢了」，而是**设备已不在 BROM 模式**：
            //   · 上一次 DA 已跳转（设备进了 DA/Preloader），BROM 命令不再应答；
            //   · 或设备已被别的工具接管。
            // 这种情况下重复点「引导 DA」永远失败，必须拔插回到 BROM。
            return Err(Error::timeout(format!(
                "GET_HW_CODE 无应答（{}/4 字节）：设备可能已离开 BROM 模式\
                 （上一次 DA 已跳转或已被其他工具占用）。请拔插 USB 让设备重新进入 BROM 后再试",
                payload.len()
            )));
        }
        // 前 2 字节 = hw code，后 2 字节 = hw version（都是大端）
        let code = read_be16(&payload[..2]);
        self.log(
            "info",
            format!("HW code = 0x{code:04X}（hwver = 0x{:04X}）", read_be16(&payload[2..])),
        );
        Ok(code)
    }

    // ── 内存读写（BROM 的 0xD1/0xD4 只作用于 RAM，不是存储分区）────────────────

    /// READ32：读 `dwords` 个 32 位字（**内存**地址，不是存储偏移）。
    pub fn read32(&self, addr: u32, dwords: u32) -> Result<Vec<u32>> {
        if !self.is_open() {
            return Err(Error::transport("会话未打开"));
        }
        if dwords == 0 {
            return Ok(Vec::new());
        }

        self.echo(&[BromCmd::Read32.value()])
            .map_err(|e| Error::protocol(format!("READ32 命令未被回显：{e}")))?;
        self.echo_u32(addr)
            .map_err(|e| Error::protocol(format!("READ32 地址 0x{addr:08X} 未被回显：{e}")))?;
        self.echo_u32(dwords)
            .map_err(|e| Error::protocol(format!("READ32 长度 {dwords} 未被回显：{e}")))?;

        let status = self.read_word(STATUS_TIMEOUT_MS)?;
        if status > 0xFF {
            return Err(Error::protocol(format!("READ32 被拒（status=0x{status:04X} @ 0x{addr:08X}）")));
        }
        let data = self.read_dwords(dwords as usize, STATUS_TIMEOUT_MS)?;
        let tail = self.read_word(STATUS_TIMEOUT_MS)?;
        if tail > 0xFF {
            return Err(Error::protocol(format!("READ32 尾状态异常（0x{tail:04X}）")));
        }
        Ok(data)
    }

    /// WRITE32：写 32 位字序列到**内存**地址。
    pub fn write32(&self, addr: u32, values: &[u32]) -> Result<()> {
        if !self.is_open() {
            return Err(Error::transport("会话未打开"));
        }
        if values.is_empty() {
            return Ok(());
        }

        self.echo(&[BromCmd::Write32.value()])
            .map_err(|e| Error::protocol(format!("WRITE32 命令未被回显：{e}")))?;
        self.echo_u32(addr)
            .map_err(|e| Error::protocol(format!("WRITE32 地址 0x{addr:08X} 未被回显：{e}")))?;
        self.echo_u32(values.len() as u32)
            .map_err(|e| Error::protocol(format!("WRITE32 长度 {} 未被回显：{e}", values.len())))?;

        let status = self.read_word(STATUS_TIMEOUT_MS)?;
        if status > 0xFF {
            return Err(Error::protocol(format!("WRITE32 被拒（status=0x{status:04X} @ 0x{addr:08X}）")));
        }
        // 参考实现：只有 status <= 3 才继续发数据（>3 视为设备拒绝但不报错）
        if status <= 3 {
            for value in values {
                self.echo_u32(*value)
                    .map_err(|e| Error::protocol(format!("WRITE32 数据字未被回显：{e}")))?;
            }
            let tail = self.read_word(STATUS_TIMEOUT_MS)?;
            if tail > 0xFF {
                return Err(Error::protocol(format!("WRITE32 尾状态异常（0x{tail:04X}）")));
            }
        }
        Ok(())
    }

    // ── DA 上传 ─────────────────────────────────────────────────────────────

    /// prepare_data 的校验和：每 2 字节按**小端** u16 异或（mtkclient prepare_data）。
    pub fn da_checksum(data: &[u8]) -> u16 {
        let mut checksum: u16 = 0;
        let mut pos = 0;
        while pos + 2 <= data.len() {
            checksum ^= u16::from_le_bytes([data[pos], data[pos + 1]]);
            pos += 2;
        }
        if pos < data.len() {
            checksum ^= data[pos] as u16;
        }
        checksum
    }

    fn upload_data(&self, data: &[u8]) -> Result<()> {
        let max_packet = {
            let tp = lock_transport(&self.tp);
            tp.max_write_packet().max(1)
        };
        let mut pos = 0usize;
        while pos < data.len() {
            if self.cancelled() {
                return Err(Error::cancelled());
            }
            let size = max_packet.min(data.len() - pos);
            {
                let mut tp = lock_transport(&self.tp);
                tp.write_all(&data[pos..pos + size])?;
            }
            pos += size;
            if pos % 0x2000 == 0 {
                // 每 32KB 插一个 0 长度写，给设备侧的接收窗口一个边界（参考实现同）。
                let mut tp = lock_transport(&self.tp);
                tp.write_all(&[])?;
            }
        }
        {
            let mut tp = lock_transport(&self.tp);
            tp.write_all(&[])?;
        }
        std::thread::sleep(UPLOAD_TAIL_DELAY);
        Ok(())
    }

    /// SEND_DA：把 DA1 镜像上传到 addr（含签名，共 `data.len()` 字节）。
    ///   sig_len = 镜像尾部签名字节数（0 表示无签名）。
    pub fn send_da(&self, addr: u32, data: &[u8], sig_len: u32) -> Result<()> {
        if !self.is_open() {
            return Err(Error::transport("会话未打开"));
        }

        let mut payload = data.to_vec();
        if payload.len() % 2 != 0 {
            payload.push(0);
        }
        let expected = Self::da_checksum(&payload);

        self.echo(&[BromCmd::SendDa.value()])
            .map_err(|e| Error::protocol(format!("SEND_DA 命令未被回显：{e}")))?;
        self.echo_u32(addr)
            .map_err(|e| Error::protocol(format!("SEND_DA 地址 0x{addr:08X} 未被回显：{e}")))?;
        self.echo_u32(payload.len() as u32)
            .map_err(|e| Error::protocol(format!("SEND_DA 长度 {} 未被回显：{e}", payload.len())))?;
        self.echo_u32(sig_len)
            .map_err(|e| Error::protocol(format!("SEND_DA 签名长度 {sig_len} 未被回显：{e}")))?;

        let status = self.read_word(STATUS_TIMEOUT_MS)?;
        if status == K_STATUS_SLA_REQUIRED {
            self.log("error", "SEND_DA 返回 0x1D0D —— 设备要求 SLA");
            return Err(Error::new(
                ErrorKind::Unsupported,
                "设备要求 SLA（0x1D0D）：该 DA 需要 Secure Legacy Auth 签名校验，\
                 当前版本不实现 SLA，无法继续。请使用与设备匹配且已解锁的固件包，或换用官方工具。",
            ));
        }
        if status > 0xFF {
            return Err(Error::protocol(format!("SEND_DA 被拒（status=0x{status:04X}）")));
        }

        self.log(
            "info",
            format!(
                "正在上传 DA1：{} 字节 @ 0x{addr:08X}（块 {}B）",
                payload.len(),
                lock_transport(&self.tp).max_write_packet()
            ),
        );
        self.upload_data(&payload)?;

        let tail = {
            let mut tp = lock_transport(&self.tp);
            tp.read_exact(4, UPLOAD_TAIL_TIMEOUT_MS)?
        };
        if tail.len() != 4 {
            return Err(Error::timeout(format!(
                "DA 上传后未收到 (checksum,status)（收到 {} 字节）",
                tail.len()
            )));
        }
        let got_checksum = read_be16(&tail[..2]);
        let got_status = read_be16(&tail[2..4]);

        if got_checksum != expected && got_checksum != 0 {
            // 参考实现把不匹配当警告（有些 DA 回 0 表示"不校验"）
            self.log(
                "warning",
                format!("DA 上传校验和不匹配（本地 0x{expected:04X} / 设备 0x{got_checksum:04X}），继续尝试跳转"),
            );
        }
        if got_status > 0xFF {
            return Err(Error::protocol(format!("DA 上传被设备拒绝（status=0x{got_status:04X}）")));
        }
        self.log("success", format!("DA1 上传完成（校验和 0x{got_checksum:04X}）"));
        Ok(())
    }

    /// JUMP_DA（0xD5，32 位 DA）。
    pub fn jump_da(&self, addr: u32) -> Result<()> {
        self.jump_da_internal(addr, false)
    }

    /// JUMP_DA64（0xDE，64 位 DA）。
    pub fn jump_da64(&self, addr: u32) -> Result<()> {
        self.jump_da_internal(addr, true)
    }

    /// JUMP_DA 的公共流程（32/64 位只差一个 echo(b"\x01")）：
    ///   echo(cmd) → 写 addr（注意：**不是 echo**）→ rdword 必须回显 addr
    ///   → [64 位：echo(b"\x01")] → rword 状态必须为 0 → sleep(100ms)
    fn jump_da_internal(&self, addr: u32, is64: bool) -> Result<()> {
        if !self.is_open() {
            return Err(Error::transport("会话未打开"));
        }
        let cmd = if is64 { BromCmd::JumpDa64 } else { BromCmd::JumpDa };
        let name = if is64 { "JUMP_DA64" } else { "JUMP_DA" };

        self.echo(&[cmd.value()])
            .map_err(|e| Error::protocol(format!("{name} 命令未被回显：{e}")))?;
        {
            let mut tp = lock_transport(&self.tp);
            if let Err(e) = tp.write_all(&be32(addr)) {
                return Err(Error::transport(format!("{name} 地址写入失败：{e}")));
            }
        }

        let res_addr = self.read_dwords(1, STATUS_TIMEOUT_MS)?;
        if res_addr[0] != addr {
            return Err(Error::protocol(format!(
                "{name} 地址回显不符（发 0x{addr:08X} / 回 0x{:08X}）",
                res_addr[0]
            )));
        }

        if is64 {
            self.echo(&[0x01])
                .map_err(|e| Error::protocol(format!("JUMP_DA64 的 64 位标志未被回显：{e}")))?;
        }

        let status = self.read_word(STATUS_TIMEOUT_MS)?;
        // 参考实现：读状态之后才 sleep（不是 sleep 之后再读）
        std::thread::sleep(JUMP_DA_SETTLE_DELAY);
        if status != 0 {
            return Err(Error::protocol(format!("{name} 返回失败状态 0x{status:04X}")));
        }
        self.log("success", format!("已跳转到 DA @ 0x{addr:08X}，等待 DA 就绪"));
        Ok(())
    }
}

/// DA 就绪字节（0xC0）便捷访问器，供 device_session 使用。
pub fn da_ready_byte() -> u8 {
    K_DA_READY_BYTE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::{MockTransport, shared_transport};

    fn session_with_rx(script: &[u8]) -> (BromSession, MockTransport) {
        let mock = MockTransport::with_rx(script);
        let shared = shared_transport(mock.clone());
        (BromSession::new(shared), mock)
    }

    #[test]
    fn handshake_success_signs_bytes() {
        // device 逐字节回 ~b & 0xFF
        let (session, mock) = session_with_rx(&[0x5F, 0xF5, 0xAF, 0xFA]);
        session.handshake().unwrap();
        assert_eq!(mock.written(), vec![0xA0, 0x0A, 0x50, 0x05]);
        assert!(mock.clear_calls() >= 1);
    }

    #[test]
    fn preloader_handshake_sends_wake_byte_before_brom_sequence() {
        let (session, mock) = session_with_rx(&[0x5F, 0xF5, 0xAF, 0xFA]);
        session.handshake_preloader_wake().unwrap();
        assert_eq!(mock.written(), vec![0xA0, 0xA0, 0x0A, 0x50, 0x05]);
    }

    #[test]
    fn handshake_timeout_when_device_silent() {
        let (mut session, _mock) = session_with_rx(&[]);
        session.set_retry_delay(Duration::from_millis(0));
        let err = session.handshake().unwrap_err();
        assert_eq!(err.kind, ErrorKind::Timeout);
    }

    #[test]
    fn handshake_garbage_never_aligns() {
        let (mut session, _mock) = session_with_rx(&[0x00; 64]);
        session.set_retry_delay(Duration::from_millis(0));
        let err = session.handshake().unwrap_err();
        assert_eq!(err.kind, ErrorKind::Timeout);
    }

    #[test]
    fn handshake_resyncs_after_wrong_byte() {
        // 先回一个错字节（matched 归零），设备随后回正确的 5F F5 AF FA；
        // 第二轮重新从 A0 开始，仍能在第一次尝试内对齐成功。
        let (session, mock) = session_with_rx(&[0x00, 0x5F, 0xF5, 0xAF, 0xFA]);
        session.handshake().unwrap();
        assert_eq!(mock.written(), vec![0xA0, 0xA0, 0x0A, 0x50, 0x05]);
    }

    #[test]
    fn handshake_cancelled_returns_cancelled() {
        let (mut session, _mock) = session_with_rx(&[]);
        session.set_retry_delay(Duration::from_millis(0));
        let cancel = Arc::new(AtomicBool::new(true));
        session.set_cancel_fn(cancel);
        let err = session.handshake().unwrap_err();
        assert_eq!(err.kind, ErrorKind::Cancelled);
    }

    #[test]
    fn da_checksum_matches_reference() {
        // 小端 u16 XOR：[01 02 03] → 0x0201 ^ 0x03 = 0x0202
        assert_eq!(BromSession::da_checksum(&[0x01, 0x02, 0x03]), 0x0202);
        assert_eq!(BromSession::da_checksum(&[0xFF, 0xFF]), 0xFFFF);
        assert_eq!(BromSession::da_checksum(&[]), 0);
        assert_eq!(BromSession::da_checksum(&[0x34]), 0x0034);
    }

    #[test]
    fn get_hw_code_reads_two_be_words() {
        let (session, _mock) = session_with_rx(&[0xFD, 0x67, 0x81, 0x80, 0x00]);
        let code = session.get_hw_code().unwrap();
        assert_eq!(code, 0x6781);
    }

    #[test]
    fn get_hw_code_rejects_stale_echo() {
        let (session, _mock) = session_with_rx(&[0xFE, 0x67, 0x81, 0x80, 0x00]);
        let err = session.get_hw_code().unwrap_err();
        assert_eq!(err.kind, ErrorKind::Protocol);
    }

    #[test]
    fn send_da_happy_path() {
        let da1 = vec![0xDAu8; 64];
        let expected = BromSession::da_checksum(&da1);
        let script = [
            &[0xD7][..],                       // echo SEND_DA
            &[0x00, 0x01, 0x00, 0x00][..],     // addr BE
            &[0x00, 0x00, 0x00, 0x40][..],     // len BE (64)
            &[0x00, 0x00, 0x00, 0x00][..],     // sig_len BE
            &[0x00, 0x00][..],                 // status OK (<= 0xFF)
            &expected.to_be_bytes()[..],       // upload tail: checksum BE
            &[0x00, 0x00][..],                 // upload tail: status BE
        ]
        .concat();
        let (session, mock) = session_with_rx(&script);
        session.send_da(0x00010000, &da1, 0).unwrap();
        // 命令流里不应包含回显错误；数据段必须以空写结尾（上传边界）
        let tx = mock.written();
        assert_eq!(&tx[..1], &[0xD7]);
        assert!(mock.empty_writes() >= 1);
    }

    #[test]
    fn send_da_sla_required_is_explicit_unsupported() {
        let da1 = vec![0xDAu8; 4];
        let script = [
            &[0xD7][..],
            &[0x00, 0x01, 0x00, 0x00][..],
            &[0x00, 0x00, 0x00, 0x04][..],
            &[0x00, 0x00, 0x00, 0x00][..],
            &[0x1D, 0x0D][..], // status = 0x1D0D → SLA
        ]
        .concat();
        let (session, _mock) = session_with_rx(&script);
        let err = session.send_da(0x00010000, &da1, 0).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Unsupported);
        assert!(err.message.contains("SLA"));
    }

    #[test]
    fn jump_da_roundtrip() {
        let script = [
            &[0xD5][..],                   // echo JUMP_DA
            &[0x00, 0x01, 0x00, 0x00][..], // addr echo (dword)
            &[0x00, 0x00][..],             // status OK
        ]
        .concat();
        let (session, mock) = session_with_rx(&script);
        session.jump_da(0x00010000).unwrap();
        let tx = mock.written();
        // echo(0xD5) + write(addr BE)
        assert_eq!(&tx[..5], &[0xD5, 0x00, 0x01, 0x00, 0x00]);
    }
}
