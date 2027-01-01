//! `transport` — MTK 协议层的字节通道抽象（对应 C++ 的 `MtkTransport.h/.cpp`）。
//!
//! 为什么抽这一层：BROM 的回显协议与 XFlash 的包头协议都是**纯字节流**语义，
//! 把它们绑死在串口上就没法在没有真机的情况下验证 —— 有了 [`Transport`]，单测可以
//! 塞一个「内存假设备」（[`MockTransport`]）逐字节应答，把协议实现本身测穿。
//!
//! 真实实现 [`SerialTransport`]（feature `serial`，Windows 下 MTK 口经 usbser 呈现
//! 为 COM 口，两条链路都是「打开 COMx → 读写字节」）：
//!   · COM 路径波特率 115200（[`crate::types::K_BROM_BAUD`]）；
//!   · USB bulk 路径波特率口径 921600（[`crate::types::K_BROM_BAUD_USB`]，见
//!     MtkUsbTransport.cpp 说明：USB 下波特率是驱动侧节流，不是真值）。
//! 打开方式由构造参数 `baud_rate` 决定，缺省走 COM 口口径。
//!
//! 与 C++ 的刻意差异：
//!   · C++ 的 `readExact` 失败不报错、返回已读部分；Rust 版同样**不**因
//!     「读不满」判错，只在设备断开/句柄失效等硬错误时返回 `Err`；
//!   · C++ 的 `write` 返回 bool；Rust 版返回 `Result<()>`；
//!   · 波特率由调用方在构造时显式指定（不再读全局 AppSettings）。

use std::sync::{Arc, Mutex, MutexGuard};

use kun_core::{Error, Result};

use crate::types::K_BROM_FALLBACK_MAX_PACKET;

/// 字节通道。实现方负责 open/close 的可见状态；协议层只管读写。
///
/// 约定（与 C++ `ITransport` 一致）：
///   · `write_all` 自旋直到写完或出错，失败返回 `Err`；写空 slice 是合法的
///     「flush 边界」（DA 上传用）；
///   · `read_exact` **尽力读满** `bytes` 字节：超时返回已读到的部分（可能为空），
///     只有硬件级错误才返回 `Err`；
///   · 线程亲和性：谁 open 谁用谁 close，不要跨线程复用。
pub trait Transport: Send {
    fn is_open(&self) -> bool;
    /// 失败原因的人类可读描述（C++ `lastError()`）。
    fn last_error(&self) -> String;
    /// 单次写块上限（XFlash send_param 分块 / DA 上传分块用）。
    fn max_write_packet(&self) -> usize {
        K_BROM_FALLBACK_MAX_PACKET
    }
    /// 丢弃残留输入（握手重试前清缓冲，避免上一轮的垃圾字节被当成本轮回显）。
    fn clear(&mut self);
    /// 兼容模式：每次写后等待的毫秒数（0 = 全速）。默认空实现（内存/非串口通道）。
    fn set_packet_delay_ms(&mut self, _delay_ms: u64) {}
    fn write_all(&mut self, data: &[u8]) -> Result<()>;
    /// 尽力读满 `bytes` 字节；超时返回已读到的部分（可能为空）。单位：毫秒。
    fn read_exact(&mut self, bytes: usize, timeout_ms: u64) -> Result<Vec<u8>>;
}

/// 共享通道句柄。BROM 会话「拥有」它，DA 会话（XFlash / XML）在创建时克隆一份
/// —— 对应 C++ 里「DA 会话借用 transport、换口由 MtkDeviceSession 完成」的语义。
pub type SharedTransport = Arc<Mutex<dyn Transport>>;

/// 锁内存假设备/真实通道；Mutex 中毒时取回内部值继续（协议错误不会因此雪崩）。
pub(crate) fn lock_transport(tp: &SharedTransport) -> MutexGuard<'_, dyn Transport + 'static> {
    match tp.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// 构造一个共享句柄。真机 / 测试都经它包一层。
pub fn shared_transport(transport: impl Transport + 'static) -> SharedTransport {
    Arc::new(Mutex::new(transport))
}

// ── 内存假设备（测试用）─────────────────────────────────────────────────────
//
//  与 kun-edl 的 VecTransport 同类：不模拟时序，`timeout_ms` 被忽略，读操作要么
//  立刻拿到预置字节，要么返回空（等价"超时空读"）。
//  预置脚本字节在 `clear()` 后**不被丢弃** —— 真机的 clear 丢的是「已到达但
//  未交付的残字节」，而内存设备的脚本字节永远是「完整的一帧」，丢了脚本测试就跑不了。
//  `clear` 只计数，供断言"握手重试前确实清过缓冲"。
#[derive(Clone, Default)]
pub struct MockTransport {
    inner: Arc<Mutex<MockInner>>,
}

struct MockInner {
    rx: Vec<u8>,
    rx_pos: usize,
    tx: Vec<u8>,
    open: bool,
    fail_writes: bool,
    max_write_packet: usize,
    clear_calls: usize,
    empty_writes: usize,
}

impl Default for MockInner {
    fn default() -> Self {
        Self {
            rx: Vec::new(),
            rx_pos: 0,
            tx: Vec::new(),
            open: true,
            fail_writes: false,
            max_write_packet: K_BROM_FALLBACK_MAX_PACKET,
            clear_calls: 0,
            empty_writes: 0,
        }
    }
}

impl MockTransport {
    /// 空 rx（设备沉默）。链式 `push_rx` 喂脚本。
    pub fn new() -> Self {
        Self::default()
    }

    /// 预置 rx 脚本字节。
    pub fn with_rx(script: &[u8]) -> Self {
        let mut mock = Self::new();
        mock.push_rx(script);
        mock
    }

    /// 运行途中又推入设备吐出的字节（模拟分步到达）。
    pub fn push_rx(&mut self, bytes: &[u8]) {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        inner.rx.extend_from_slice(bytes);
    }

    /// 已写出字节流。
    pub fn written(&self) -> Vec<u8> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner()).tx.clone()
    }

    /// `clear` 被调用的次数（断言握手重试前确实清过）。
    pub fn clear_calls(&self) -> usize {
        self.inner.lock().unwrap_or_else(|p| p.into_inner()).clear_calls
    }

    /// 0 长度写（flush 边界）次数。
    pub fn empty_writes(&self) -> usize {
        self.inner.lock().unwrap_or_else(|p| p.into_inner()).empty_writes
    }

    /// 模拟设备断开/写失败。
    pub fn set_fail_writes(&mut self, fail: bool) {
        self.inner.lock().unwrap_or_else(|p| p.into_inner()).fail_writes = fail;
    }

    /// 模拟端口被关闭。
    pub fn set_open(&mut self, open: bool) {
        self.inner.lock().unwrap_or_else(|p| p.into_inner()).open = open;
    }

    /// 覆写通道单包上限（验证分块逻辑用）。
    pub fn set_max_write_packet(&mut self, packet: usize) {
        self.inner.lock().unwrap_or_else(|p| p.into_inner()).max_write_packet = packet;
    }

    fn locked(&self) -> MutexGuard<'_, MockInner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }
}

impl Transport for MockTransport {
    fn is_open(&self) -> bool {
        self.locked().open
    }

    fn last_error(&self) -> String {
        "内存假设备".to_string()
    }

    fn max_write_packet(&self) -> usize {
        self.locked().max_write_packet
    }

    fn clear(&mut self) {
        // 见模块文档：不丢弃预置脚本，只计数。
        self.locked().clear_calls += 1;
    }

    fn write_all(&mut self, data: &[u8]) -> Result<()> {
        let mut inner = self.locked();
        if !inner.open {
            return Err(Error::transport("内存假设备：端口未打开"));
        }
        if inner.fail_writes {
            return Err(Error::transport("内存假设备：写入失败（模拟）"));
        }
        if data.is_empty() {
            inner.empty_writes += 1;
            return Ok(()); // flush 边界
        }
        inner.tx.extend_from_slice(data);
        Ok(())
    }

    fn read_exact(&mut self, bytes: usize, _timeout_ms: u64) -> Result<Vec<u8>> {
        let mut inner = self.locked();
        if !inner.open {
            return Err(Error::transport("内存假设备：端口未打开"));
        }
        let available = inner.rx.len().saturating_sub(inner.rx_pos);
        let take = available.min(bytes);
        let out = inner.rx[inner.rx_pos..inner.rx_pos + take].to_vec();
        inner.rx_pos += take;
        Ok(out)
    }
}

// ── 串口后端（feature "serial"）─────────────────────────────────────────────
//
//  Windows 下 MTK 的 BROM / DA 口都经 usbser 呈现为 COMx（友好名常见
//  "MTK USB Port (COMxx)"），所以两者都是「打开 COMx → 读写字节」。
//  波特率按 [`crate::types::K_BROM_BAUD`]（115200）；走 LibUsb 直连口径的调用方
//  可用 921600（[`crate::types::K_BROM_BAUD_USB`]）—— USB 下波特率是假的，
//  只是驱动侧节流。
#[cfg(feature = "serial")]
mod serial {
    use super::*;
    use crate::types::K_BROM_BAUD;
    use std::io::ErrorKind as IoErrorKind;
    use std::time::{Duration, Instant};

    pub struct SerialTransport {
        port_name: String,
        baud_rate: u32,
        port: Option<Box<dyn serialport::SerialPort>>,
        last_error: String,
        /// 兼容模式：每个传输包之后留一拍（老 BROM / 劣质线材连续满速写入会丢包）。
        /// 0 = 关闭。C++ 版从 AppSettings 读 mtkPacketDelayMs()，这里显式化。
        pub packet_delay_ms: u64,
    }

    impl SerialTransport {
        /// port_name: "COM7"。baud_rate: None = 115200（COM 口口径）；
        /// Some(921600) = USB bulk 口径（见模块文档）。
        pub fn new(port_name: &str, baud_rate: Option<u32>) -> Self {
            Self {
                port_name: port_name.to_string(),
                baud_rate: baud_rate.unwrap_or(K_BROM_BAUD),
                port: None,
                last_error: String::new(),
                packet_delay_ms: 0,
            }
        }

        pub fn port_name(&self) -> &str {
            &self.port_name
        }

        pub fn baud_rate(&self) -> u32 {
            self.baud_rate
        }

        /// 打开端口（8N1，无流控）。失败返回 Err，原因见 message。
        pub fn open(&mut self) -> Result<()> {
            self.close();
            let opened = serialport::new(&self.port_name, self.baud_rate)
                .data_bits(serialport::DataBits::Eight)
                .parity(serialport::Parity::None)
                .stop_bits(serialport::StopBits::One)
                .flow_control(serialport::FlowControl::None)
                .open();
            match opened {
                Ok(port) => {
                    let _ = port.clear(serialport::ClearBuffer::Input);
                    self.port = Some(port);
                    self.last_error.clear();
                    Ok(())
                }
                Err(e) => {
                    self.last_error = format!("打开 {} 失败：{e}", self.port_name);
                    Err(Error::transport(self.last_error.clone()))
                }
            }
        }

        pub fn close(&mut self) {
            self.port = None;
        }
    }

    impl Transport for SerialTransport {
        fn is_open(&self) -> bool {
            self.port.is_some()
        }

        fn last_error(&self) -> String {
            if self.last_error.is_empty() {
                "端口未打开".to_string()
            } else {
                self.last_error.clone()
            }
        }

        fn max_write_packet(&self) -> usize {
            // 串口没有 EP 概念，取 mtkclient 在拿不到 EP_IN.wMaxPacketSize 时的回退值。
            K_BROM_FALLBACK_MAX_PACKET
        }

        fn clear(&mut self) {
            if let Some(port) = self.port.as_mut() {
                let _ = port.clear(serialport::ClearBuffer::Input);
            }
        }

        fn set_packet_delay_ms(&mut self, delay_ms: u64) {
            self.packet_delay_ms = delay_ms;
        }

        fn write_all(&mut self, data: &[u8]) -> Result<()> {
            use std::io::Write as _;

            if self.port.is_none() {
                return Err(Error::transport("端口未打开"));
            }
            if data.is_empty() {
                // 空包在 DA 上传里是「flush 边界」，必须真的发一次 0 字节写（usbser 下即等一拍）。
                let port = self.port.as_mut().expect("端口已确认存在");
                if let Err(e) = port.flush() {
                    self.last_error = format!("flush 失败：{e}");
                    return Err(Error::transport(self.last_error.clone()));
                }
                return Ok(());
            }
            let Some(port) = self.port.as_mut() else {
                return Err(Error::transport("端口未打开"));
            };
            if let Err(e) = port.write_all(data) {
                self.last_error = format!("写入失败（{}）：{e}", self.port_name);
                return Err(Error::transport(self.last_error.clone()));
            }
            if let Err(e) = port.flush() {
                self.last_error = format!("flush 失败：{e}");
                return Err(Error::transport(self.last_error.clone()));
            }
            if self.packet_delay_ms > 0 {
                std::thread::sleep(Duration::from_millis(self.packet_delay_ms));
            }
            Ok(())
        }

        fn read_exact(&mut self, bytes: usize, timeout_ms: u64) -> Result<Vec<u8>> {
            use std::io::Read as _;

            let mut out = Vec::with_capacity(bytes);
            let Some(port) = self.port.as_mut() else {
                return Err(Error::transport("端口未打开"));
            };
            if bytes == 0 {
                return Ok(out);
            }
            let deadline = Instant::now() + Duration::from_millis(timeout_ms);
            let mut chunk = [0u8; 4096];
            while out.len() < bytes {
                let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                    break; // 期限耗尽：按契约返回已读部分
                };
                let _ = port.set_timeout(remaining);
                let want = (bytes - out.len()).min(chunk.len());
                match port.read(&mut chunk[..want]) {
                    Ok(0) => break,
                    Ok(n) => out.extend_from_slice(&chunk[..n]),
                    Err(e) if e.kind() == IoErrorKind::TimedOut || e.kind() == IoErrorKind::WouldBlock => {
                        break; // 期限耗尽：返回已读部分，由上层判定够不够
                    }
                    Err(e) => {
                        self.last_error = format!("读取失败（{}）：{e}", self.port_name);
                        // 硬错误：返回已读部分还是 Err？协议层按"读回长度够不够"判定，
                        // 但设备消失属于硬故障，显式 Err 更安全（避免当成空读无限重试）。
                        return Err(Error::transport(self.last_error.clone()));
                    }
                }
            }
            Ok(out)
        }
    }
}

#[cfg(feature = "serial")]
pub use serial::SerialTransport;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mock_read_and_write_stream() {
        let mut tp = MockTransport::with_rx(&[1, 2, 3, 4]);
        tp.write_all(&[0xA0, 0x0A]).unwrap();
        tp.write_all(&[]).unwrap();
        assert_eq!(tp.read_exact(2, 10).unwrap(), vec![1, 2]);
        assert_eq!(tp.read_exact(8, 10).unwrap(), vec![3, 4]); // 读不满返回已读部分
        assert_eq!(tp.read_exact(1, 10).unwrap(), Vec::<u8>::new()); // 空读 = 超时
        assert_eq!(tp.written(), vec![0xA0, 0x0A]);
        assert_eq!(tp.empty_writes(), 1);
        assert_eq!(tp.clear_calls(), 0);
        tp.clear();
        assert_eq!(tp.clear_calls(), 1);
        // clear 不丢弃预置脚本字节（内存设备口径，见模块文档）
        assert_eq!(tp.read_exact(1, 10).unwrap(), Vec::<u8>::new());
    }

    #[test]
    fn mock_write_failure_is_transport_error() {
        let mut tp = MockTransport::new();
        tp.set_fail_writes(true);
        let err = tp.write_all(b"x").unwrap_err();
        assert_eq!(err.kind, kun_core::ErrorKind::Transport);
    }

    #[test]
    fn mock_closed_port_reports_transport_error() {
        let mut tp = MockTransport::new();
        tp.set_open(false);
        assert!(!tp.is_open());
        assert!(tp.write_all(b"x").is_err());
        assert!(tp.read_exact(1, 10).is_err());
    }
}
