//! EDL 主链路编排（C++ `app/EdlWorker.cpp` 的前半段：Programmer 上传 → Firehose 就绪）。
//!
//! 与 C++ 的对应：
//!   · `uploadProgrammer`（EdlWorker → SaharaClient）→ [`upload_programmer`]
//!   · 之后 EdlWorker 会 `configure` + 逐 LUN 探测容量 → [`configure_storage`]
//!
//! 错误取消：所有入口接受 `&AtomicBool`，协议层每个循环/块边界都会检查（与 C++ 一致）。

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use kun_core::{DeviceInfo, Result, StorageType};
use kun_edl::firehose::FirehoseClient;
use kun_edl::sahara::SaharaClient;
use kun_edl::transport::Transport;
use kun_edl::Callbacks;

/// Sahara 握手 + Programmer 上传的结果。
#[derive(Debug)]
pub struct HandshakeOutcome {
    /// 命令模式查询 + Firehose 日志汇总出的设备信息（命令查询可能部分为空 —— 尽力而为）。
    pub device_info: DeviceInfo,
    /// END_TRANSFER 携带的状态码；`None` = 无 END_TRANSFER（正常是有的，除非错误路径）。
    pub end_transfer_status: Option<u32>,
}

/// 上传 Programmer 并等待 Firehose 就绪。
///
/// `query_sahara_identity` = true 时先做 Sahara 命令模式身份查询（设备信息尽力填充）；
/// 小米等定制 BootROM 在 VIP 首传时走 false（与 C++ 行为一致）。
pub fn upload_programmer<T: Transport>(
    transport: &mut T,
    programmer_path: &Path,
    query_sahara_identity: bool,
    cancelled: &AtomicBool,
    callbacks: Callbacks,
) -> Result<HandshakeOutcome> {
    let mut device_info = DeviceInfo::default();
    let mut end_status = 0u32;
    {
        let mut client = SaharaClient::new(transport, cancelled, callbacks);
        client.upload_programmer(programmer_path, &mut device_info, query_sahara_identity, Some(&mut end_status))?;
    }
    Ok(HandshakeOutcome {
        device_info,
        end_transfer_status: Some(end_status),
    })
}

/// 上传 Sahara 多镜像引导（9008devprg 这类 `qsahara_device_programmer.xml` 包）。
///
/// 与 [`upload_programmer`] 唯一的区别是协议层调用：按设备请求的 image_id 逐个
/// 回发清单里的镜像，而不是只发一个 programmer 文件。清单必须先经
/// [`crate::sahara_programmer::load`] 解析/核对（缺文件在这里之前就拦掉）。
pub fn upload_sahara_images<T: Transport>(
    transport: &mut T,
    images: &[(u32, PathBuf)],
    programmer_image_id: u32,
    query_sahara_identity: bool,
    cancelled: &AtomicBool,
    callbacks: Callbacks,
) -> Result<HandshakeOutcome> {
    let refs: Vec<(u32, &Path)> = images
        .iter()
        .map(|(id, path)| (*id, path.as_path()))
        .collect();
    let mut device_info = DeviceInfo::default();
    {
        let mut client = SaharaClient::new(transport, cancelled, callbacks);
        client.upload_firmware_images(
            &refs,
            &mut device_info,
            query_sahara_identity,
            programmer_image_id,
        )?;
    }
    Ok(HandshakeOutcome {
        device_info,
        end_transfer_status: None,
    })
}

/// Firehose 配置结果（configure + LUN0 容量探测）。
#[derive(Debug)]
pub struct ConfigureOutcome {
    /// 协商出的 payload 上限（RAW 分片依据）。
    pub maximum_payload: u64,
    /// LUN0 字节容量；`None` = loader 没返回（空设备等），调用方按「容量未知」处理。
    pub lun0_storage_bytes: Option<u64>,
    /// Firehose 日志观测到的存储/芯片线索（已合并进 device_info）。
    pub device_info: DeviceInfo,
}

/// `configure` + 逐（LUN0）探测存储容量。
///
/// 注意：逐 LUN 探测会刷 `storage_info_query_lun` 上下文，探测前/后一直是 0；
/// 容量为 0/未返回时返回 `None` —— **不猜、不兜底**（空设备必须 fail-closed，
/// 见 docs/rust-rewrite-plan.md「LunCapacity」一节）。
pub fn configure_storage<T: Transport>(
    transport: &mut T,
    storage: StorageType,
    cancelled: &AtomicBool,
    callbacks: Callbacks,
) -> Result<ConfigureOutcome> {
    let mut client = FirehoseClient::new(transport, cancelled, callbacks);
    client.configure(storage)?;
    let lun0_bytes = client.get_storage_info(0).ok().filter(|&bytes| bytes > 0);
    let mut device_info = DeviceInfo::default();
    client.enrich_device_info(&mut device_info);
    Ok(ConfigureOutcome {
        maximum_payload: client.maximum_payload(),
        lun0_storage_bytes: lun0_bytes,
        device_info,
    })
}
