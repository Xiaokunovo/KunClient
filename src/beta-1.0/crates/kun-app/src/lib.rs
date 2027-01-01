//! `kun-app` — 刷写编排层。
//!
//! **M0 范围**（本次落地）：EDL 主链路的「通用 Transport」编排入口：
//!   ① `upload_programmer`：Sahara 握手 + Programmer 上传（+ 可选的命令模式身份查询）；
//!   ② `configure_storage`：Firehose 配置（8 MiB 申请 + NAK 降档）+ LUN0 容量探测。
//! 全部逻辑接受任意 `Transport` 实现 —— 与 C++ 行为逐步对齐的每一层都可以不接真机验证。
//!
//! **后续里程碑**（见 docs/rust-rewrite-plan.md）：M2 串口后端 + 设备发现 + rawprogram
//! 全流程；M3 MTK/OPPO VIP；M4 账号/订阅/云端；M5 Slint UI。

pub mod auth;
pub mod billing;
pub mod billing_service;
pub mod chunked_download;
pub mod cloud;
pub mod config;
pub mod crypto;
pub mod diag;
pub mod dpapi;
pub(crate) mod json_util;
pub mod migrate;
pub mod diag_extra;
pub mod edl_session;
pub mod env_report;
pub mod sahara_programmer;
pub mod external_tools;
pub mod adb_gpt;
pub mod achievement_wall;
pub mod fastboot_fallback;
pub mod flash_session;
pub mod host_os;
pub mod shortcut_exec;
pub mod net;
pub mod permissions;
pub mod resource_download;
pub mod route;
pub mod update;
pub mod update_service;
pub mod tools;
pub mod tools_extra;
pub mod xiaomi_ota;
pub mod oplus_rom;
pub mod payload_manifest;
pub(crate) mod time_util;

pub use edl_session::{
    ConfigureOutcome, FirehoseAdoption, HandshakeOutcome, LinkState, adopt_firehose,
    configure_storage, finish_pending_sahara_transfer, probe_link_state, upload_programmer,
    upload_sahara_images,
};
