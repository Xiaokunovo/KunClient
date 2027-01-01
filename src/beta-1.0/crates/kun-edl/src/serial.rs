#![cfg(feature = "serial")]
//! 真机串口后端 —— C++ `SerialTransport`（qcusbser 对齐工艺）的 Rust 移植。
//!
//! 对齐要点：921600 Baud 8N1、DTR=1 / RTS=0（qcusbser 不开 DTR 不上报 bulk-IN）、
//! 内核/驱动侧队列与 Qt 用户态缓冲一致（4 MiB）、取消操作 50ms 粒度可感知、
//! 交付前缀 64 KiB 才压缩（避免每片传输 O(n²) 搬内存）。
//!
//! 已知差距（诚实标注）：C++ 用 `SetupComm(收/发队列 4 MiB)` 直接把内核队列放大；
//! `serialport` crate 没有等价 API，改用「读线程即时搬运 + 用户态 4 MiB 预算」达到同一效果。
//! 如实测发现 HELLO 丢包，需要专门的 windows-sys SetupComm 直调（未来补）。

use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use kun_core::{Error, Result};
use serialport::{SerialPort, StopBits, Parity, FlowControl, DataBits};

use crate::transport::Transport;

/// 单次 fillBuffer 最多攒多少字节（4 MiB）。
const FILL_BUDGET: usize = 4 * 1024 * 1024;
/// 已交付前缀攒够这么多才压缩缓冲区。
const COMPACT_THRESHOLD: usize = 64 * 1024;
/// 阻塞等待的单片时长（只决定取消多久被感知）。
const WAIT_SLICE_MS: u64 = 50;
/// 单次串口 write 的最大块。Windows qcusbser：整片 8MiB 会触发 ERROR_INVALID_PARAMETER(87)，
/// 64KiB 太慢（排空往返开销占比高）；256KiB 是实测折中——足够小避开驱动参数错误，
/// 又比 64KiB 少 4 倍排空次数。如某机型仍报 87，回退到 64KiB。
const WRITE_CHUNK: usize = 256 * 1024;

pub struct SerialPortTransport {
    port: Option<Box<dyn SerialPort>>,
    buffer: Vec<u8>,
    read_offset: usize,
    /// 读串口时的中转缓冲（复用，避免每块都分配）。
    ///
    /// 🔴 2026-12-13：原来每次 fill_buffer 都 `vec![0u8; want]`（最多 4 MiB），
    ///    读 GPT / 回读校验时每 1 MiB 一块 → 每块一次 4 MiB 分配 + 一次清零。
    ///    分配器要清零 4 MiB，在 921600 波特率下这段清零时间比传输本身还长。
    ///    改成复用一块按需增长的缓冲，零分配。
    scratch: Vec<u8>,
    cancelled: Option<Arc<AtomicBool>>,
}

impl SerialPortTransport {
    pub fn new(cancelled: Option<Arc<AtomicBool>>) -> Self {
        Self {
            port: None,
            buffer: Vec::new(),
            read_offset: 0,
            scratch: Vec::new(),
            cancelled,
        }
    }

    pub fn open(&mut self, port_name: &str) -> Result<()> {
        self.close();
        let mut port = serialport::new(port_name, 921_600)
            .data_bits(DataBits::Eight)
            .parity(Parity::None)
            .stop_bits(StopBits::One)
            .flow_control(FlowControl::None)
            .timeout(Duration::from_millis(WAIT_SLICE_MS))
            .open()
            .map_err(|e| Error::transport(format!("打开 {port_name} 失败：{e}")))?;
        // qcusbser 不开 DTR 不上报 bulk-IN；部分固件对 RTS 敏感（保持 0）
        let _ = port.write_data_terminal_ready(true);
        let _ = port.write_request_to_send(false);
        self.buffer.clear();
        self.read_offset = 0;
        self.port = Some(port);
        Ok(())
    }

    pub fn close(&mut self) {
        if let Some(port) = self.port.take() {
            let _ = port.clear(serialport::ClearBuffer::All);
        }
        self.buffer.clear();
        self.read_offset = 0;
    }

    fn port(&mut self) -> Result<&mut Box<dyn SerialPort>> {
        self.port
            .as_mut()
            .ok_or_else(|| Error::transport("串口尚未打开"))
    }

    fn was_cancelled(&self) -> bool {
        self.cancelled
            .as_ref()
            .map(|c| c.load(Ordering::Relaxed))
            .unwrap_or(false)
    }

    fn buffered(&self) -> usize {
        self.buffer.len().saturating_sub(self.read_offset)
    }

    fn compact_buffer(&mut self) {
        if self.read_offset == 0 {
            return;
        }
        if self.read_offset >= self.buffer.len() {
            self.buffer.clear();
            self.read_offset = 0;
            return;
        }
        if self.read_offset < COMPACT_THRESHOLD {
            return;
        }
        self.buffer.drain(..self.read_offset);
        self.read_offset = 0;
    }

    /// 把端口里已到的数据搬进内部缓冲（最多 budget 字节，受 FILL_BUDGET 与超时约束）。
    fn fill_buffer(&mut self, timeout_ms: u64, budget: usize) -> Result<()> {
        if self.was_cancelled() {
            return Err(Error::cancelled());
        }
        self.compact_buffer();
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);

        // 缓冲非空直接补到预算上限（读满 budget 或超时返回现有数据）
        if self.buffered() > 0 {
            let room = budget.min(FILL_BUDGET.saturating_sub(self.buffered()));
            if room == 0 {
                return Ok(());
            }
            let want = available_or(self, room).min(room);
            if want == 0 {
                // 端口当前没有新字节：以前直接 Ok(()) 返回，外层 read_exactly/read_until
                // 立即重入 → 死循环空转烧 100% CPU 直到超时。这里让出极短时间（也被取消
                // 检查与 deadline 覆盖），既不打满 CPU 又能及时感知新数据到达。
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Ok(());
                }
                std::thread::sleep(remaining.min(Duration::from_millis(2)));
                return Ok(());
            }
            // 复用 scratch：只在需要时扩容，不再每次 vec![0u8; want]（清零 4 MiB 很贵）
            if self.scratch.len() < want {
                self.scratch.resize(want, 0);
            }
            // 🔴 先把 scratch 拆出来：`self.port()` 也要 &mut self，
            //    同时 `&mut self.scratch` 会二次可变借用（E0499）。
            let mut scratch = std::mem::take(&mut self.scratch);
            self.port()?.set_timeout(Duration::from_millis(50)).map_err(|e| Error::transport(format!("timeout: {e}")))?;
            let result = self.port()?.read(&mut scratch[..want]);
            self.scratch = scratch;
            return match result {
                Ok(n) => {
                    self.buffer.extend_from_slice(&self.scratch[..n]);
                    Ok(())
                }
                Err(e) if e.kind() == std::io::ErrorKind::TimedOut => Ok(()),
                Err(e) => Err(Error::transport(format!("串口读取失败：{e}"))),
            };
        }

        // 等首字节：50ms 切片阻塞读，取消操作随时可感知
        while self.buffered() == 0 {
            if self.was_cancelled() {
                return Err(Error::cancelled());
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(Error::timeout("等待设备数据超时"));
            }
            if self.scratch.len() < 4096 {
                self.scratch.resize(4096, 0);
            }
            let slice = remaining.min(Duration::from_millis(WAIT_SLICE_MS));
            // 同上：scratch 拆出来再调 port()，避免二次可变借用。
            let mut scratch = std::mem::take(&mut self.scratch);
            self.port()?.set_timeout(slice).map_err(|e| Error::transport(format!("timeout: {e}")))?;
            let result = self.port()?.read(&mut scratch[..4096]);
            self.scratch = scratch;
            match result {
                Ok(n) => self.buffer.extend_from_slice(&self.scratch[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {}
                Err(e) => return Err(Error::transport(format!("串口读取失败：{e}"))),
            }
        }
        Ok(())
    }
}

fn available_or(transport: &mut SerialPortTransport, cap: usize) -> usize {
    transport
        .port
        .as_mut()
        .and_then(|p| p.bytes_to_read().ok())
        .map(|n| (n as usize).min(cap))
        .unwrap_or(cap)
}

impl Drop for SerialPortTransport {
    fn drop(&mut self) {
        self.close();
    }
}

impl Transport for SerialPortTransport {
    fn is_open(&self) -> bool {
        self.port.is_some()
    }

    fn clear(&mut self) {
        self.buffer.clear();
        self.read_offset = 0;
        if let Some(port) = self.port.as_mut() {
            let _ = port.clear(serialport::ClearBuffer::All);
        }
    }

    fn write_all(&mut self, data: &[u8], timeout_ms: u64) -> Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        if self.was_cancelled() {
            return Err(Error::cancelled());
        }
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let mut written = 0usize;
        let mut zero_writes = 0u32;
        while written < data.len() {
            if self.was_cancelled() {
                return Err(Error::cancelled());
            }
            let end = (written + WRITE_CHUNK).min(data.len());
            let count = self
                .port()?
                .write(&data[written..end])
                .map_err(|e| Error::transport(format!("串口写入失败：{e}")))?;
            if count == 0 {
                // Windows 串口在设备端重启端口时可能瞬时返回 0（configure 后 programmer 会重启端口）。
                // 不立即失败，短暂让出后重试；连续多次 0 才判定设备断开。
                zero_writes += 1;
                if zero_writes >= 3 {
                    return Err(Error::transport("串口写入返回 0 字节（设备可能已断开）".to_string()));
                }
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
            zero_writes = 0;
            written += count;
            if written >= data.len() {
                break;
            }
            if Instant::now() >= deadline {
                return Err(Error::timeout(format!("串口写入超时（{written}/{} 字节）", data.len())));
            }
            // 不在每批之间 sleep(50ms)：256KiB 在 921600 下只需 ~2ms 传输，
            // 每批睡 50ms 会让 96% 的时间空耗。直接连续写下批，靠驱动队列背压自然限速。
        }
        // 收尾排空：bytes_to_write 归零才代表整片已交给驱动
        loop {
            if self.was_cancelled() {
                return Err(Error::cancelled());
            }
            match self.port()?.bytes_to_write() {
                Ok(0) => return Ok(()),
                Ok(_) => {
                    if Instant::now() >= deadline {
                        return Err(Error::timeout("等待串口发送完成超时"));
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(e) => return Err(Error::transport(format!("读取串口发送状态失败：{e}"))),
            }
        }
    }

    fn peek_exactly(&mut self, size: usize, timeout_ms: u64) -> Result<Vec<u8>> {
        self.read_exactly_impl(size, timeout_ms, false)
    }

    fn read_exactly(&mut self, size: usize, timeout_ms: u64) -> Result<Vec<u8>> {
        self.read_exactly_impl(size, timeout_ms, true)
    }

    /// 把数据读进调用方缓冲：省掉「内部缓冲 → 新 Vec → 再拷贝」的一次分配与拷贝。
    ///
    /// 读 GPT / 回读校验都是 1 MiB 一块，几十块下来省掉的是几十 MB 的
    /// 分配 + 拷贝（外加分配器清零时间）。
    fn read_into(&mut self, out: &mut [u8], timeout_ms: u64) -> Result<usize> {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let mut filled = 0usize;
        while filled < out.len() {
            if self.was_cancelled() {
                return Err(Error::cancelled());
            }
            // 内部缓冲已有的先拷过去
            let buffered = self.buffered();
            if buffered > 0 {
                let take = buffered.min(out.len() - filled);
                out[filled..filled + take]
                    .copy_from_slice(&self.buffer[self.read_offset..self.read_offset + take]);
                self.read_offset += take;
                filled += take;
                if filled == out.len() {
                    return Ok(filled);
                }
                continue;
            }
            let remaining = deadline.saturating_duration_since(Instant::now()).as_millis() as u64;
            if remaining == 0 {
                return Err(Error::timeout(format!(
                    "等待设备数据超时（需要 {} 字节，已读到 {filled} 字节）",
                    out.len()
                )));
            }
            self.fill_buffer(remaining.min(5_000), FILL_BUDGET)?;
        }
        Ok(filled)
    }

    fn read_until(&mut self, marker: &[u8], max_size: usize, timeout_ms: u64) -> Result<Vec<u8>> {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            if self.buffered() > 0 {
                let available = &self.buffer[self.read_offset..];
                let limit = available.len().min(max_size);
                if let Some(index) = find_subslice(&available[..limit], marker) {
                    let end = index + marker.len();
                    let out = available[..end].to_vec();
                    self.read_offset += end;
                    return Ok(out);
                }
                if self.buffered() >= max_size {
                    return Err(Error::protocol(format!(
                        "读帧超过上限（{max_size} 字节）仍未见到结束标记"
                    )));
                }
            }
            let remaining = deadline.saturating_duration_since(Instant::now()).as_millis() as u64;
            if remaining == 0 {
                return Err(Error::timeout("等待设备数据超时（未见帧结束标记）"));
            }
            self.fill_buffer(remaining.min(5_000), FILL_BUDGET)?;
        }
    }

    fn buffered_bytes(&self) -> usize {
        self.buffered()
    }
}

impl SerialPortTransport {
    fn read_exactly_impl(&mut self, size: usize, timeout_ms: u64, consume: bool) -> Result<Vec<u8>> {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        while self.buffered() < size {
            if self.was_cancelled() {
                return Err(Error::cancelled());
            }
            let remaining = deadline.saturating_duration_since(Instant::now()).as_millis() as u64;
            if remaining == 0 {
                return Err(Error::timeout(format!(
                    "等待设备数据超时（需要 {size} 字节，缓冲区仅 {} 字节）",
                    self.buffered()
                )));
            }
            self.fill_buffer(remaining.min(5_000), FILL_BUDGET)?;
        }
        let available = &self.buffer[self.read_offset..];
        let out = available[..size].to_vec();
        if consume {
            self.read_offset += size;
        }
        Ok(out)
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}
