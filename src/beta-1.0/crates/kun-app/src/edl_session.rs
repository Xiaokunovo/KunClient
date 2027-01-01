//! EDL 主链路编排（C++ `app/EdlWorker.cpp` 的前半段：Programmer 上传 → Firehose 就绪）。
//!
//! 与 C++ 的对应：
//!   · `uploadProgrammer`（EdlWorker → SaharaClient）→ [`upload_programmer`]
//!   · EdlWorker 的「NOP 就绪探测 → configure → 探测容量」→ [`configure_storage`]
//!
//! 错误取消：所有入口接受 `&AtomicBool`，协议层每个循环/块边界都会检查（与 C++ 一致）。

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use kun_core::{DeviceInfo, Result, StorageType};
use kun_edl::firehose::FirehoseClient;
use kun_edl::sahara::{SaharaClient, SAHARA_END_TRANSFER, SAHARA_HELLO};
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

// ───────────────────────────────────────────────────────────────────────────
//  连接期状态探测（C++ `EdlWorker` 的「先看设备在哪个模式，再决定发不发引导」）
// ───────────────────────────────────────────────────────────────────────────

/// 串口上被动观察到的设备状态。
///
/// C++ `EdlWorker` 在打开端口后先 `peekExactly(8, 400ms)`，**只看不读**：
/// 有 Sahara HELLO 才走引导流程；没有则先按 Firehose 探测。这样当另一个工具
/// 已经传完引导、设备停在 Firehose 时，不会被误当成 Sahara 再灌一遍唤醒包。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkState {
    /// 设备在发 Sahara HELLO：必须上传引导。
    Sahara,
    /// 设备发了 END_TRANSFER 等主机回 DONE：引导已传完，只差交接。
    SaharaEndTransfer,
    /// 没有 Sahara 帧：可能是 Firehose，也可能端口刚打开还没数据。
    NotSahara,
}

/// 被动探测窗口。与 C++ `EdlWorker` 一致：BootROM 的 HELLO 通常立刻到；
/// 窗口太长只会给每次连接增加无谓延迟。
const SAHARA_PEEK_MS: u64 = 400;
/// Firehose 直连探测的超时。与 C++ 一致：给刚启动的 programmer 留 2s。
const FIREHOSE_PROBE_MS: u64 = 2_000;

/// 连接期状态探测：peek 不消费字节，后续 Sahara/Firehose 流程仍能读到完整帧。
pub fn probe_link_state<T: Transport>(transport: &mut T) -> LinkState {
    match transport.peek_exactly(8, SAHARA_PEEK_MS) {
        Ok(header) => classify_sahara_prefix(&header).unwrap_or(LinkState::NotSahara),
        Err(_) => {
            // 只到了部分字节：不能「见字节即 Sahara」，必须用命令字确认。
            // 这是 C++ 真机踩过的坑：把 Firehose 的残留日志当 Sahara，
            // 再往活着的会话写唤醒包，表现就是「连接失败」。
            if transport.buffered_bytes() == 0 {
                return LinkState::NotSahara;
            }
            match transport.peek_exactly(4, 0) {
                Ok(prefix) => classify_sahara_prefix(&prefix).unwrap_or(LinkState::NotSahara),
                Err(_) => LinkState::NotSahara,
            }
        }
    }
}

fn classify_sahara_prefix(bytes: &[u8]) -> Option<LinkState> {
    if bytes.len() < 4 {
        return None;
    }
    let command = u32::from_le_bytes(bytes[..4].try_into().ok()?);
    let length = bytes.get(4..8).map(|b| u32::from_le_bytes(b.try_into().expect("4 bytes")));
    let plausible = |min: u32, max: u32| length.map_or(true, |len| (min..=max).contains(&len));
    match command {
        SAHARA_HELLO if plausible(48, 1024 * 1024) => Some(LinkState::Sahara),
        SAHARA_END_TRANSFER if plausible(16, 1024 * 1024) => {
            Some(LinkState::SaharaEndTransfer)
        }
        _ => None,
    }
}

/// 设备已经完成 Programmer 传输（END_TRANSFER 已到）时，只补一次 DONE 握手。
pub fn finish_pending_sahara_transfer<T: Transport>(
    transport: &mut T,
    cancelled: &AtomicBool,
    callbacks: Callbacks,
) -> Result<()> {
    let mut client = SaharaClient::new(transport, cancelled, callbacks);
    client.finish_pending_transfer()
}

/// Firehose 直连接管结果。
#[derive(Debug)]
pub struct FirehoseAdoption {
    pub outcome: ConfigureOutcome,
    /// `true` = 设备上的存储已经配置过（例如另一个工具建立过会话），
    /// 本轮只发了查询命令，没有重发 `configure`。
    pub already_configured: bool,
}

/// 设备已在 Firehose 时直接接管，**不传引导**。
///
/// 对应 C++ `EdlWorker` 的直连分支：`<nop>` 探测（2s）→ `getstorageinfo`；
/// 存储已经配置过就直接读分区表，未配置才补一次 `configure`。
/// 返回 `Ok(None)` = 设备没应答 NOP，调用方应改走 Sahara 引导流程。
pub fn adopt_firehose<T: Transport>(
    transport: &mut T,
    storage: StorageType,
    cancelled: &AtomicBool,
    callbacks: Callbacks,
) -> Result<Option<FirehoseAdoption>> {
    let mut configured_outcome = None;
    {
        let mut client = FirehoseClient::new(transport, cancelled, callbacks.clone());
        if client.ping(FIREHOSE_PROBE_MS).is_err() {
            return Ok(None);
        }
        // getstorageinfo 成功且有容量，说明存储已经 configure 过（别的工具或上一次
        // 会话）。此时不能再发 configure：部分 loader 会重置 RAW 会话/payload。
        if let Ok(bytes) = client.get_storage_info(0) {
            if bytes > 0 {
                let mut device_info = DeviceInfo::default();
                client.enrich_device_info(&mut device_info);
                configured_outcome = Some(ConfigureOutcome {
                    maximum_payload: client.maximum_payload(),
                    lun0_storage_bytes: Some(bytes),
                    device_info,
                });
            }
        }
    }

    if let Some(outcome) = configured_outcome {
        return Ok(Some(FirehoseAdoption {
            outcome,
            already_configured: true,
        }));
    }

    // 设备在 Firehose，但存储还没配置：补一次 configure 再继续。
    let outcome = configure_storage(transport, storage, cancelled, callbacks)?;
    Ok(Some(FirehoseAdoption {
        outcome,
        already_configured: false,
    }))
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

/// programmer 从 Sahara DONE 到能应答 `<nop>` 的启动空窗。
///
/// 前五档与 C++ `EdlWorker` 完全一致；多镜像 `9008devprg` 在部分平台启动更慢，
/// 尾档延长到 3s/4s（总预算约 13s）。设备一旦应答立即进入 `configure`，
/// 快固件不会被这张表拖慢。
const FIREHOSE_READY_TIMEOUTS_MS: &[u64] =
    &[120, 180, 300, 600, 1_200, 1_500, 2_000, 3_000, 4_000];

/// VIP 认证材料（OPPO / 一加等机型在 `configure` 之前必须过这一关）。
///
/// 顺序是 **programmer 传完 → VIP 认证（Digest → Verify → Sign → SHA-256 → Configure）**，
/// 中间**不能**插 NOP 就绪探测：普通 programmer 启动期接受 `<nop>` 探活，但 OPPO VIP
/// programmer 启动后等的首个包是签名分区表 Digest 的 RAW 数据，先到的 `<nop>` 会触发
/// 设备端 VIP 验签失败并失联（真机日志见 [`configure_storage_with_vip`]）。
/// 未认证的普通小米 loader 回 `Only nop and sig tag can be recevied before authentication`
/// 时，由 `configure_storage_with_vip` 的非 VIP 分支自动尝试内置 `<sig>` 认证。
#[derive(Debug, Clone, Copy)]
pub struct VipAuth<'a> {
    pub digest_path: &'a str,
    pub signature_path: &'a str,
}

/// NOP 就绪探测 + `configure` + 逐（LUN0）探测存储容量。
///
/// 必须先等 Firehose 就绪再发 `configure`：设备刚收完 Sahara 时 programmer 还在
/// 启动，立刻发 configure 会丢进空窗，8s 后只报「等待 Firehose ACK 超时」——
/// 这正是 1.0.0 beta 真机日志里的失败形态。
///
/// 没有芯片线索时会跳过小米内置兼容签名（fail-closed）：内置签名只对骁龙 888
/// 及更早机型有效，无法确认芯片时不再盲试。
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
    configure_storage_with_vip(transport, storage, cancelled, callbacks, None, None, None)
}

/// 同 [`configure_storage`]，但可带 VIP 认证材料（OPPO）、自定义小米签名（256 字节）
/// 与 Sahara 观测到的芯片线索 `chip_hint`（`model` / `msm_id` / 芯片代号均可）。
///
/// 带 `vip` 时顺序是 **VIP 认证（内部已含 configure）→ 读容量**，**不能先做 NOP 探测**。
/// 认证步骤本身会下发 `configure`，所以不再重复调用 `client.configure`。
/// `xiaomi_signature` 仅在非 VIP 路径生效：设备回「要求认证」时优先用它做 `<sig>` 认证；
/// 没有提供时只有芯片明确属于骁龙 888 及更早（`chip_may_use_builtin`）才回退内置兼容签名，
/// 新芯片 / 未知芯片一律不尝试内置签名。
pub fn configure_storage_with_vip<T: Transport>(
    transport: &mut T,
    storage: StorageType,
    cancelled: &AtomicBool,
    callbacks: Callbacks,
    vip: Option<VipAuth<'_>>,
    xiaomi_signature: Option<&[u8]>,
    chip_hint: Option<&str>,
) -> Result<ConfigureOutcome> {
    let mut client = FirehoseClient::new(transport, cancelled, callbacks);
    match vip {
        Some(auth) => {
            // 🔴 真机日志（beta-19.17，欧加 8Gen3 / SM8650）：
            //    Programmer 传输完成
            //    刷机通道: ERROR: VIP img authentication failed with smc_status = 0xfffffffe, rsp_0 = 0x40000b
            //    刷机通道: ERROR: Verifying signature failed with 7
            //    刷机通道: ERROR: Authentication of signed hash failed 0
            //    刷机通道: ERROR: Failed to read XML command -1
            //    → programmer 未应答 NOP，设备失联
            //
            // OPPO VIP programmer 启动后先等主机发送**签名分区表（Digest）**作为首个 RAW 包，
            // 在 Digest 之前发 `<nop value="ping" />` 会被它当成签名表去验签（SMC 返回
            // 0xfffffffe），验签失败后直接不再应答后续 XML 命令。
            // 对齐 C++ `EdlWorker.cpp`：带 VIP 时跳过 NOP 就绪探测，直接进入
            // `initialize_oplus_vip` —— 它内部先等 Programmer 的 Partition Info 请求
            // （800ms 窗口），请求没到也会预发送 Digest，抢在 Programmer 看门狗复位之前。
            // initialize_oplus_vip 内部已完成 Digest → Verify → Sign → SHA-256 → Configure。
            client.initialize_oplus_vip(auth.digest_path, auth.signature_path, storage)?;
        }
        None => {
            // NOP 就绪探测只属于非 VIP 路径：普通 programmer 启动期间就靠 `<nop>` 探活。
            client.wait_until_ready(FIREHOSE_READY_TIMEOUTS_MS)?;
            // 没有 OPPO VIP 材料时的两条路径：
            //
            // 1. 先正常 configure；
            // 2. 如果设备要求认证（回 `Only nop and sig tag can be recevied before
            //    authentication`），按芯片决定是否自动尝试小米内置签名再重试一次。
            //
            // ## 为什么必须自动重试
            //
            // 这条报错是小米 888 及更早机型进 Firehose 后的**标准行为** ——
            // 它们要求先过 `<sig>` 认证才能 configure。用户不知道要手动点
            // 「授权」再重来一遍；直接失败会让人以为设备不兼容。
            //
            // ## 为什么新芯片不试（2026-12-25 真机反馈）
            //
            // 内置签名只对骁龙 888 及更早有效；888 之后（8 Gen 1 / SM8450 起）
            // 校验方式变了，盲试 5 个签名会被设备拒绝甚至失联，连存储芯片 /
            // 字库牌子都读不出来。所以只有 `chip_may_use_builtin(芯片)` 为真才试；
            // 新芯片 / 未知芯片直接提示需要自定义签名。
            match client.configure(storage) {
                Ok(()) => {}
                Err(err) if is_authentication_required(&err) => {
                    if xiaomi_signature.is_none() {
                        let chip_code = chip_hint.and_then(kun_edl::chip::resolve_chip_code);
                        let builtin_allowed = chip_code
                            .as_deref()
                            .map(kun_edl::xiaomi_sig::chip_may_use_builtin)
                            .unwrap_or(false);
                        if !builtin_allowed {
                            let shown = chip_hint
                                .map(kun_edl::chip::qualcomm_chip_display_name)
                                .map(|s| s.trim().to_string())
                                .filter(|s| !s.is_empty() && s != "Qualcomm")
                                .unwrap_or_else(|| "未识别芯片".to_string());
                            return Err(kun_core::Error::new(
                                kun_core::ErrorKind::Protocol,
                                format!(
                                    "设备要求授权：内置兼容签名仅支持骁龙 888 及更早机型（当前芯片：{shown}），已跳过兼容签名尝试 —— 请在「设置 → VIP 签名」里选择「小米 · 自定义签名」并粘贴该机型的签名后重试"
                                ),
                            ));
                        }
                    }
                    // 用户自定义签名（授权弹窗「小米自定义」）优先；没给才回退内置兼容签名。
                    let authenticated = if let Some(signature) = xiaomi_signature {
                        client.authenticate_xiaomi_signature(signature)?
                    } else {
                        // 用协议层的日志回调，而不是 client 的私有 log_line。
                        client.authenticate_xiaomi_builtin()?
                    };
                    if !authenticated {
                        // 全被拒：明确告诉用户该怎么做，比只抛原始的 authentication 报错有用得多。
                        let message = if xiaomi_signature.is_some() {
                            "设备要求授权，提供的自定义小米签名被拒绝 —— 请确认签名与该机型匹配后重试"
                        } else {
                            "设备要求授权：5 个内置兼容签名全部未通过 —— 该引导需要与机型匹配的签名。\
                             请在「设置 → VIP 签名」里粘贴该机型的自定义签名后重试；\
                             或在云端引导列表里换一条其它免授权引导后重试"
                        };
                        return Err(kun_core::Error::new(
                            kun_core::ErrorKind::Protocol,
                            message,
                        ));
                    }
                    // 认证过了，再 configure 一次（这次不应再报认证错）
                    client.configure(storage)?;
                }
                Err(err) => return Err(err),
            }
        }
    }
    let lun0_bytes = client.get_storage_info(0).ok().filter(|&bytes| bytes > 0);
    let mut device_info = DeviceInfo::default();
    client.enrich_device_info(&mut device_info);
    Ok(ConfigureOutcome {
        maximum_payload: client.maximum_payload(),
        lun0_storage_bytes: lun0_bytes,
        device_info,
    })
}

/// 这个错误是不是「设备要求先认证」。
///
/// 小米/OPPO 的高通 loader 在未认证时会回：
/// `Only nop and sig tag can be recevied before authentication`
/// （原文拼写就是 `recevied`，不能改）。
///
/// 判断放在这里而不是协议层，是因为**同一个错误在不同阶段含义不同**：
/// 协议层只负责如实转述设备的话，由调用方决定「要不要尝试认证」。
fn is_authentication_required(err: &kun_core::Error) -> bool {
    let text = err.message.to_ascii_lowercase();
    text.contains("only nop and sig tag")
        || text.contains("before authentication")
        // 本模块自己生成的认证失败提示（跳过内置签名 / 内置签名全被拒 / 自定义签名被拒）
        || err.message.contains("设备要求授权")
}

/// 供 CLI 的失败兜底判断「认证被拒」：此时不能重开端口再重试（设备并未重新枚举，
/// 重连只会重复 configure / 兼容签名尝试）。
pub fn is_auth_rejection(err: &kun_core::Error) -> bool {
    is_authentication_required(err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kun_edl::transport::{Transport, VecTransport};

    fn frame(inner: &str) -> Vec<u8> {
        format!("<?xml version=\"1.0\"?><data>{inner}</data>").into_bytes()
    }

    fn hello_packet() -> Vec<u8> {
        let mut out = Vec::with_capacity(48);
        out.extend_from_slice(&SAHARA_HELLO.to_le_bytes());
        out.extend_from_slice(&48u32.to_le_bytes());
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out.resize(48, 0);
        out
    }

    fn end_transfer_packet() -> Vec<u8> {
        let mut out = Vec::with_capacity(16);
        out.extend_from_slice(&SAHARA_END_TRANSFER.to_le_bytes());
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out
    }

    fn storage_info_frame() -> Vec<u8> {
        let info = r#"{&quot;storage_info&quot;:{&quot;mem_type&quot;:&quot;UFS&quot;,&quot;total_blocks&quot;:65536,&quot;block_size&quot;:8192,&quot;lun_size&quot;:[536870912,25690112]}}"#;
        frame(&format!(r#"<log value="{info}" /><response value="ACK" />"#))
    }

    #[test]
    fn probe_recognizes_sahara_hello_without_consuming_it() {
        let hello = hello_packet();
        let mut transport = VecTransport::new(&hello);
        assert_eq!(probe_link_state(&mut transport), LinkState::Sahara);
        assert_eq!(
            transport.buffered_bytes(),
            hello.len(),
            "探测必须是 peek，不能吃掉后面的 HELLO"
        );
    }

    #[test]
    fn probe_recognizes_partial_hello_and_pending_end_transfer() {
        let hello = hello_packet();
        let mut partial = VecTransport::new(&hello[..4]);
        assert_eq!(
            probe_link_state(&mut partial),
            LinkState::Sahara,
            "只到 4 字节也要用命令字识别 HELLO"
        );

        let transfer = end_transfer_packet();
        let mut pending = VecTransport::new(&transfer);
        assert_eq!(probe_link_state(&mut pending), LinkState::SaharaEndTransfer);
        assert_eq!(pending.buffered_bytes(), transfer.len());
    }

    #[test]
    fn probe_treats_non_sahara_prefix_as_firehose_or_unknown() {
        let mut transport = VecTransport::new(br#"<?xml version="1.0"?><data>"#);
        assert_eq!(probe_link_state(&mut transport), LinkState::NotSahara);

        let mut empty = VecTransport::new(&[]);
        assert_eq!(probe_link_state(&mut empty), LinkState::NotSahara);
    }

    #[test]
    fn adopt_reuses_configured_firehose_without_sending_configure() {
        let mut rx = frame(r#"<response value="ACK" />"#);
        rx.extend_from_slice(&storage_info_frame());
        let mut transport = VecTransport::new(&rx);
        let cancelled = AtomicBool::new(false);

        let adoption = adopt_firehose(
            &mut transport,
            StorageType::Ufs,
            &cancelled,
            Callbacks::new(),
        )
        .expect("探测不应失败")
        .expect("设备应答了 NOP，应识别为 Firehose");

        assert!(adoption.already_configured);
        assert_eq!(adoption.outcome.lun0_storage_bytes, Some(536_870_912));
        let tx = String::from_utf8_lossy(transport.pushed());
        assert!(tx.contains("<nop"));
        assert!(tx.contains("getstorageinfo"));
        assert!(
            !tx.contains("<configure"),
            "存储已配置时不能再发 configure，避免重置别人的会话"
        );
    }

    #[test]
    fn adopt_configures_when_storage_not_ready() {
        let mut rx = frame(r#"<response value="ACK" />"#); // ping
        rx.extend_from_slice(&frame(r#"<response value="ACK" />"#)); // getstorageinfo -> 0
        rx.extend_from_slice(&frame(r#"<response value="ACK" />"#)); // wait_until_ready NOP
        rx.extend_from_slice(&frame(r#"<response value="ACK" />"#)); // configure
        rx.extend_from_slice(&storage_info_frame()); // configure 后的容量探测
        let mut transport = VecTransport::new(&rx);
        let cancelled = AtomicBool::new(false);

        let adoption = adopt_firehose(
            &mut transport,
            StorageType::Ufs,
            &cancelled,
            Callbacks::new(),
        )
        .expect("探测不应失败")
        .expect("设备应答了 NOP，应识别为 Firehose");

        assert!(!adoption.already_configured);
        assert_eq!(adoption.outcome.lun0_storage_bytes, Some(536_870_912));
        let tx = String::from_utf8_lossy(transport.pushed());
        assert!(tx.contains("<configure"), "存储未配置时必须补 configure");
    }

    #[test]
    fn adopt_returns_none_when_nop_is_not_answered() {
        let mut transport = VecTransport::new(&[]);
        let cancelled = AtomicBool::new(false);
        let adoption = adopt_firehose(
            &mut transport,
            StorageType::Ufs,
            &cancelled,
            Callbacks::new(),
        )
        .expect("探测本身不应报错");
        assert!(adoption.is_none(), "没有 ACK 时调用方应回退 Sahara");
    }

    /// 认证被拒时：888 之后的新芯片不发送任何 `<sig>`，也不做 payload 降档重试。
    #[test]
    fn auth_required_on_new_chip_skips_builtin_signatures() {
        let mut rx = frame(r#"<response value="ACK" />"#); // NOP 就绪
        rx.extend_from_slice(&frame(
            r#"<log value="ERROR: Only nop and sig tag can be recevied before authentication." /><response value="NAK" />"#,
        ));
        let mut transport = VecTransport::new(&rx);
        let cancelled = AtomicBool::new(false);

        let err = configure_storage_with_vip(
            &mut transport,
            StorageType::Ufs,
            &cancelled,
            Callbacks::new(),
            None,
            None,
            Some("SM8550 (Snapdragon 8 Gen 2)"),
        )
        .expect_err("888 之后的新芯片不应尝试内置兼容签名");
        assert!(is_auth_rejection(&err), "CLI 需要据此跳过「重开端口重试」兜底");
        let message = err.to_string();
        assert!(message.contains("888"), "报错应说明只支持 888 及更早：{message}");
        assert!(message.contains("SM8550"), "报错应带当前芯片：{message}");

        let tx = String::from_utf8_lossy(transport.pushed()).to_string();
        assert!(!tx.contains("<sig"), "888 之后不应发送签名命令：{tx}");
        assert_eq!(
            tx.matches("<configure").count(),
            1,
            "设备只是要求认证，不应降档重发 configure：{tx}"
        );
    }

    /// 真机日志里的未知硬件 ID（Xiaomi 001CA0E1）：无法确认是 888 及更早，按 fail-closed 跳过。
    #[test]
    fn auth_required_with_unknown_chip_fails_closed() {
        let mut rx = frame(r#"<response value="ACK" />"#);
        rx.extend_from_slice(&frame(
            r#"<log value="ERROR: Only nop and sig tag can be recevied before authentication." /><response value="NAK" />"#,
        ));
        let mut transport = VecTransport::new(&rx);
        let cancelled = AtomicBool::new(false);

        let err = configure_storage_with_vip(
            &mut transport,
            StorageType::Ufs,
            &cancelled,
            Callbacks::new(),
            None,
            None,
            Some("001CA0E1"),
        )
        .expect_err("未知芯片应跳过内置签名并报错");
        assert!(is_auth_rejection(&err), "未知芯片的认证拒绝同样不能被当成重连场景");
        let message = err.to_string();
        assert!(message.contains("001CA0E1"), "报错应带原始芯片标识：{message}");
        assert!(message.contains("888"), "报错应说明只支持 888 及更早：{message}");

        let tx = String::from_utf8_lossy(transport.pushed()).to_string();
        assert!(!tx.contains("<sig"), "未知芯片不应发送 <sig 命令：{tx}");
    }
}
