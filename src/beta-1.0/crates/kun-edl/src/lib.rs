//! `kun-edl` — Qualcomm EDL (Emergency Download) 协议栈，Rust 重写。
//!
//! 对应 C++ 的 `src/cpp/protocol/` + `src/cpp/transport/`。
//! 传输层抽象为 [`transport::Transport`]：真机后端 M2 以 `--features serial` 挂载，
//! 单元测试用 [`transport::VecTransport`]（内存脚本设备，覆盖全部协议逻辑路径）。
//!
//! 实现原则：以 C++ 产品线验证过的行为为可执行规格，逐函数对齐（含注释里的踩坑结论），
//! **不调用、不接入** C++/Qt 代码。

pub mod chip;
pub mod firehose;
pub mod sahara;
pub mod storage_brand;
#[cfg(feature = "serial")]
pub mod serial;
pub mod transport;
pub mod vip;
pub mod xml;
pub mod xiaomi_sig;

#[cfg(feature = "serial")]
pub use serial::SerialPortTransport;

use std::sync::Arc;

/// 日志回调（C++ `LogCallback`）：每行一条人类可读消息。
/// Arc 共享：同一条刷写链路里 Sahara → Firehose 顺序复用同一组回调。
pub type LogCallback = Option<Arc<dyn Fn(&str) + Send + Sync>>;
/// 进度回调（C++ `ProgressCallback`）：(已完成字节, 总字节)。
pub type ProgressCallback = Option<Arc<dyn Fn(u64, u64) + Send + Sync>>;

/// 回调容器（避免 SaharaClient / FirehoseClient 各收两个参数错位）。
#[derive(Default, Clone)]
pub struct Callbacks {
    pub log: LogCallback,
    pub progress: ProgressCallback,
}

impl Callbacks {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_log(mut self, log: impl Fn(&str) + Send + Sync + 'static) -> Self {
        self.log = Some(Arc::new(log));
        self
    }

    pub fn with_progress(mut self, progress: impl Fn(u64, u64) + Send + Sync + 'static) -> Self {
        self.progress = Some(Arc::new(progress));
        self
    }
}
