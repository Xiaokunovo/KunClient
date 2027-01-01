//! 串口通道（Windows 下 MTK 口经 usbser 呈现为 COM 口）。
//!
//! `serial` feature 未开启时退化为「明确不可用」的桩，绝不静默假成功。

use std::time::Duration;

#[cfg(not(feature = "serial"))]
use kun_core::Result;

#[cfg(not(feature = "serial"))]
use super::{ConnectionType, Port};

#[cfg(feature = "serial")]
mod imp {
    use std::io::{Read, Write};
    use std::time::Duration;

    use kun_core::{Error, Result};
    use serialport::ClearBuffer;

    use super::super::{ConnectionType, Port};

    pub struct SerialPort {
        inner: Option<Box<dyn serialport::SerialPort>>,
        port_name: String,
        baudrate: u32,
        connection_type: ConnectionType,
        timeout: Duration,
    }

    impl SerialPort {
        /// 打开一个 COM 口。`baudrate=None` 用阶段默认波特率。
        pub fn open(port_name: &str, baudrate: Option<u32>, connection_type: ConnectionType) -> Result<Self> {
            let baud = baudrate.unwrap_or_else(|| connection_type.default_baudrate());
            let timeout = Duration::from_millis(1000);
            let inner = serialport::new(port_name, baud)
                .timeout(timeout)
                .open()
                .map_err(|e| Error::io(format!("打开串口 {port_name} 失败：{e}")))?;
            Ok(Self {
                inner: Some(inner),
                port_name: port_name.to_string(),
                baudrate: baud,
                connection_type,
                timeout,
            })
        }

        pub fn baudrate(&self) -> u32 {
            self.baudrate
        }
    }

    impl Port for SerialPort {
        fn is_open(&self) -> bool {
            self.inner.is_some()
        }

        fn last_error(&self) -> String {
            String::new()
        }

        fn clear(&mut self) {
            if let Some(port) = &mut self.inner {
                let _ = port.clear(ClearBuffer::Input);
            }
        }

        fn write_all(&mut self, buf: &[u8]) -> Result<()> {
            let Some(port) = &mut self.inner else {
                return Err(Error::io("串口未打开"));
            };
            let mut written = 0;
            while written < buf.len() {
                match port.write(&buf[written..]) {
                    Ok(0) => continue,
                    Ok(n) => written += n,
                    Err(e) => return Err(Error::io(format!("串口写失败：{e}"))),
                }
            }
            Ok(())
        }

        fn read_exact(&mut self, buf: &mut [u8]) -> Result<usize> {
            let Some(port) = &mut self.inner else {
                return Err(Error::io("串口未打开"));
            };
            let mut total = 0;
            while total < buf.len() {
                match port.read(&mut buf[total..]) {
                    Ok(0) => continue,
                    Ok(n) => total += n,
                    Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
                        return Err(Error::timeout("串口读超时"));
                    }
                    Err(e) => return Err(Error::io(format!("串口读失败：{e}"))),
                }
            }
            Ok(total)
        }

        fn close(&mut self) {
            self.inner.take();
        }

        fn set_timeout(&mut self, timeout: Option<Duration>) -> Result<()> {
            self.timeout = timeout.unwrap_or(Duration::from_millis(1000));
            if let Some(port) = &mut self.inner {
                port.set_timeout(self.timeout).map_err(|e| Error::io(format!("设置串口超时失败：{e}")))?;
            }
            Ok(())
        }

        fn get_connection_type(&self) -> ConnectionType {
            self.connection_type
        }

        fn get_port_name(&self) -> String {
            self.port_name.clone()
        }
    }
}

#[cfg(feature = "serial")]
pub use imp::SerialPort;

#[cfg(not(feature = "serial"))]
pub struct SerialPort {
    connection_type: ConnectionType,
    port_name: String,
}

#[cfg(not(feature = "serial"))]
impl SerialPort {
    pub fn open(port_name: &str, _baudrate: Option<u32>, connection_type: ConnectionType) -> Result<Self> {
        let _ = (port_name, connection_type);
        Err(kun_core::Error::unsupported(
            "此构建未编入串口后端（需要 --features serial）",
        ))
    }
}

#[cfg(not(feature = "serial"))]
impl Port for SerialPort {
    fn is_open(&self) -> bool {
        false
    }
    fn last_error(&self) -> String {
        "serial feature 未编入".to_string()
    }
    fn clear(&mut self) {}
    fn write_all(&mut self, _buf: &[u8]) -> Result<()> {
        Err(kun_core::Error::unsupported("此构建未编入串口后端"))
    }
    fn read_exact(&mut self, _buf: &mut [u8]) -> Result<usize> {
        Err(kun_core::Error::unsupported("此构建未编入串口后端"))
    }
    fn close(&mut self) {}
    fn set_timeout(&mut self, _timeout: Option<Duration>) -> Result<()> {
        Ok(())
    }
    fn get_connection_type(&self) -> ConnectionType {
        self.connection_type
    }
    fn get_port_name(&self) -> String {
        self.port_name.clone()
    }
}

/// 供上层做超时常量转换的小工具。
pub fn millis(ms: u64) -> Duration {
    Duration::from_millis(ms)
}