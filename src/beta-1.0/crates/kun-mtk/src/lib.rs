//! `kun-mtk` — MediaTek（联发科）刷写栈，Rust 重写。
//!
//! 对应 C++ 的 `src/cpp/kc/mtk/`（`Mtk*.h/.cpp` + `ScatterParser.*`）。
//! 实现原则：以 C++ 产品线验证过的行为为可执行规格，逐函数对齐（含字节级线格式与
//! 注释里的踩坑结论），**不调用、不接入** C++/Qt 代码。
//!
//! 线格式要点（与 C++ 版同一口径）：
//!   · BROM 握手：host 逐字节发 `A0 0A 50 05`，device 逐字节回 `~b & 0xFF`；
//!   · BROM 命令：发命令字节 → 读回同一字节做确认（echo）；多字节字段一律**大端**；
//!   · DA/XFlash 包头：12 字节 `<magic=0xFEEEEEEF, datatype, length>` 全**小端**；
//!   · XML DA 的 payload 是 `<da><version>1.0</version>…</da>` 文本并以 NUL 结尾，
//!     包头与 XFlash 共用 —— 「XML DA 是另一套协议栈」只对高层命令成立。
//!
//! 模块划分对应 C++ 文件名：
//!   [`types`] MtkTypes（常量/枚举/region→DA 目标映射）、
//!   [`transport`] MtkTransport（Transport trait + 内存假设备 + 串口后端）、
//!   [`usb`] MtkUsbTransport（本构建不含 libusb：恒失败壳，见模块文档）、
//!   [`brom`] MtkBrom（BROM 会话）、[`da_file`] MtkDaFile（DA 文件解析）、
//!   [`scatter`] ScatterParser、[`xml_session`] MtkXmlSession、[`xml_da`] MtkXmlDa、
//!   [`xflash`] MtkXflash、[`device`] MtkDevice（设备发现）、
//!   [`device_session`] MtkDeviceSession（整机编排）、[`worker`] MtkWorker。
//!
//! 错误统一 [`kun_core::Error`] / [`kun_core::ErrorKind`]；取消信号为
//! `std::sync::atomic::AtomicBool`（经 `Arc` 共享）；进度回调为 `Box<dyn Fn(u64, u64)>`。
//! 真机强依赖、本 crate 未实现的路径一律返回 `ErrorKind::Unsupported`，绝不静默假成功。

pub mod boot_control;
pub mod brom;
pub mod crypto;
pub mod da_file;
pub mod device;
pub mod device_session;
pub mod exploit;
pub mod scatter;
pub mod scatter_xml;
pub mod storage;
pub mod transport;
pub mod types;
pub mod usb;
pub mod worker;
pub mod xflash;
pub mod xml_da;
pub mod xml_session;

pub use kun_core::{Error, ErrorKind, Result};
