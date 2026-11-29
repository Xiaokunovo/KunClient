//! `kun-core` — KunClient Rust 重写的基础层（零依赖）。
//!
//! 对应 C++ 的 `core/Types.h`（类型与回调签名）、`core/*.h` 里的公共小工具。
//! 错误统一走 [`Error`] / [`Result`]：C++ 的 `QString* error` 输出参数在这里变成
//! `Result<T, Error>`；错误种类 [`ErrorKind`] 供机器判断，消息保持中文给人看。

pub mod bytes;
pub mod crc32;
pub mod error;
pub mod types;
pub mod xml;

pub use error::{Error, ErrorKind, Result};
pub use types::{DeviceInfo, PartitionInfo, SessionState, StorageType};
pub use xml::{XmlStartElement, scan_start_elements};
