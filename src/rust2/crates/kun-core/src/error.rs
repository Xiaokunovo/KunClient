//! 统一错误类型（替代 C++ 的 `QString* error` 输出参数）。

use std::fmt;

/// 机器可读的错误种类。消息随意改，这里不变 —— 与 C++ `stateKey` 同一原则。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorKind {
    /// 串口/USB 传输层失败（写失败、读超时、端口断开）。
    Transport,
    /// 协议层收到不符合预期的帧（长度异常、保留命令、XML 损坏）。
    Protocol,
    /// 等待设备响应超时（Sahara Hello / Firehose ACK 等）。
    Timeout,
    /// 用户取消（刷机中途点「停止」）。
    Cancelled,
    /// 调用方参数非法（空文件、越界扇区、空字符串）。
    InvalidInput,
    /// 需要的信息/文件/分区不存在。
    NotFound,
    /// 文件/IO 错误（打开 Programmer 失败等）。
    Io,
    /// 校验和/签名校验失败。
    Checksum,
    /// 功能尚未移植到 Rust 版（诚实标记，不静默假成功）。
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub kind: ErrorKind,
    /// 给人看的中文说明（与 C++ 版口径一致）。
    pub message: String,
}

impl Error {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub fn transport(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Transport, message)
    }
    pub fn protocol(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Protocol, message)
    }
    pub fn timeout(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Timeout, message)
    }
    pub fn cancelled() -> Self {
        Self::new(ErrorKind::Cancelled, "操作已停止")
    }
    pub fn invalid_input(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::InvalidInput, message)
    }
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::NotFound, message)
    }
    pub fn io(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Io, message)
    }
    pub fn checksum(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Checksum, message)
    }
    pub fn unsupported(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Unsupported, message)
    }

    pub fn is(&self, kind: ErrorKind) -> bool {
        self.kind == kind
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelled_has_stable_kind() {
        let err = Error::cancelled();
        assert!(err.is(ErrorKind::Cancelled));
        assert_eq!(err.to_string(), "操作已停止");
    }
}
