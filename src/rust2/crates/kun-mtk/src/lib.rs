//! `kun-mtk` — MediaTek（联发科）刷写栈，Rust 重写。
//!
//! 协议层按 penumbra 1.1.0（`core/src/{connection,da,core/storage}`）的分层重写：
//! **只参考协议流程、常量与字节布局，独立实现，不复制其源码**（penumbra 为
//! AGPL-3.0-or-later，本项目为 GPL-3.0-only）。
//!
//! 分层（自下而上）：
//!   · [`port`]：字节通道（[`port::Port`] trait + 串口后端 + 测试脚本端口）；
//!   · [`connection`]：BROM / Preloader 命令会话（握手、echo、GET_HW_CODE、
//!     SEND_DA / JUMP_DA / SEND_AUTH、READ32 …，多字节字段大端）；
//!   · [`da`]：Download Agent 协议层
//!       - [`da::xflash`] / [`da::xflash_flash`] / [`da::xflash_boot`]：XFlash V5 二进制协议
//!         （12 字节小端帧、状态帧、DeviceCtrl、读写擦、DA1/DA2 上线、SLA）；
//!       - [`da::xml`]：XML V6 文本命令协议（`CMD:START` / `CMD:END` 生命周期、ACK、
//!         DOWNLOAD-FILE / UPLOAD-FILE / PROGRESS-REPORT）；
//!   · [`devinfo`]：设备读数 / 存储模型（eMMC / UFS）/ 设备分区模型；
//!   · [`gpt`]：设备 GPT 解析（PGPT / SGPT）与分区映射；
//!   · [`session`]：已引导 DA 会话的统一门面（`DaSession` + `boot_with_da`）；
//!   · [`worker`]：刷写编排（作业校验、原子落盘、UI 回调）。
//!
//! 离线/解析模块保持独立：[`da_file`]（DA 文件条目与 region 解析）、[`scatter`]、
//! [`storage`]（离线 GPT / 存储模型）、[`boot_control`]（bootctrl / seccfg）、
//! [`crypto`]（RPMB 帧）、[`device`]（USB 设备发现）、[`usb`]（LibUsb 通道，可选 feature）、
//! [`exploit`]（仅契约与占位，不含任何利用逻辑或载荷）。
//!
//! 错误统一 [`kun_core::Error`] / [`kun_core::ErrorKind`]；取消信号为
//! `std::sync::atomic::AtomicBool`（经 `Arc` 共享）；进度回调为 `Box<dyn Fn(u64, u64)>`。
//! 真机强依赖、本 crate 未实现的路径一律返回 `ErrorKind::Unsupported`，绝不静默假成功。

pub mod boot_control;
pub mod connection;
pub mod crypto;
pub mod da;
pub mod da_file;
pub mod device;
pub mod devinfo;
pub mod exploit;
pub mod gpt;
pub mod port;
pub mod scatter;
pub mod scatter_xml;
pub mod session;
pub mod storage;
pub mod types;
pub mod usb;
pub mod worker;

pub use kun_core::{Error, ErrorKind, Result};