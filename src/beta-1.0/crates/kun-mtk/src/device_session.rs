//! `device_session` — 整机编排：BROM 会话 → 引导 DA → XFlash / XML（DA2）会话。
//!
//! 对应 C++ 的 `MtkDeviceSession.h/.cpp`。这是 UI 唯一需要打交道的 MTK 对象。
//! 一次完整的 DA 引导（boot_da）流程：
//!   ① 解析 DA 文件（[`crate::da_file`]）→ 按 hw code 选条目；
//!   ② 取 region[1] = DA1 → BROM 的 SEND_DA / JUMP_DA；
//!   ③ 🔴 设备跳转后会以 PID 0x2001 **重新枚举**（Windows 下 COM 口号会变）
//!      → 轮询发现 DA 口并换掉 transport；
//!   ④ 等 0xC0 → SYNC → SETUP_ENVIRONMENT → SETUP_HW_INIT_PARAMS → 读回 SYNC；
//!   ⑤ 若 connection agent == "brom"：需要 DRAM 参数（EMI）—— 从 preloader 里抠；
//!   ⑥ 取 region[2] = DA2（去掉尾部签名）→ BOOT_TO 引导到 stage2；
//!   ⑦ SLA 状态探一下：启用则明确告知"不支持 SLA"而不是静默失败。
//!
//! 两条并行的 DA 会话形态（**互斥**，一台设备上只会有一条）：
//!   · boot_da()    → XflashSession：二进制 XFlash 包（12 字节包头），主流平台；
//!   · boot_da_xml() → XmlSession    ：XML 命令，MTK_DA_v6 XML DA 覆盖 XFlash 覆盖不到的新平台。
//!
//! 🔴 全程在调用方自己的线程里执行（阻塞 IO）；一个实例一个线程。

use std::path::Path;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use kun_core::{Error, Result};

#[cfg(not(feature = "serial"))]
use kun_core::ErrorKind;

use crate::brom::BromSession;
use crate::da_file::{DaEntry, extract_emi_from_preloader, parse_da_file, pick_for_hw_code, read_region};
#[cfg(feature = "serial")]
use crate::device;
#[cfg(feature = "serial")]
use crate::device::MtkUsbDevice;
#[cfg(feature = "serial")]
use crate::types::DeviceStage;
use crate::types::{LogFn, ProgressFn};
use crate::transport::SharedTransport;
use crate::xflash::XflashSession;
use crate::xml_da::XmlDa;
use crate::xml_session::XmlSession;

#[cfg(feature = "serial")]
const DA_POLL_ROUNDS: u32 = 60; // 60 × 150ms ≈ 9s：老平台（天玑 1200 及以下）DA 重新枚举偏慢
#[cfg(feature = "serial")]
const DA_POLL_INTERVAL_MS: u64 = 150;

/// 整机会话。失败/取消后必须丢弃重建（DA 通道失效后的 RAW 通道不可复用）。
pub struct MtkDeviceSession {
    brom: Option<BromSession>,
    xflash: Option<XflashSession>,
    xml: Option<XmlSession>,
    da_ready: bool,
    cancel: Option<Arc<AtomicBool>>,
    progress_slot: Arc<Mutex<Option<ProgressFn>>>,
    log_slot: Arc<Mutex<Option<LogFn>>>,
    com_port: String,
    hw_code: u16,
    using_usb: bool,
    usb_endpoint_summary: String,
    /// 回退到串口时的原因（LibUsb 那条路为什么没用上）；空 = 没试过或没回退。
    /// 仅串口构建里 announce_channel 会读它。
    #[allow(dead_code)]
    usb_fallback_note: String,
    /// set_log_fn 之前产生的日志行（会话在 open_brom 内就有几行日志，
    /// 调用方在 open 返回后才 set_log_fn —— 提前缓冲，避免丢行）。
    pending_logs: Arc<Mutex<Vec<(String, String)>>>,
    /// 兼容模式包间隔（毫秒）；0 = 全速。BROM 与 DA 共用/切换通道时都要带上。
    packet_delay_ms: u64,
    /// 测试钩子：跳过"重新枚举 DA 口"的扫描，直接用给定 transport 作为 DA 通道。
    da_transport_override: Option<SharedTransport>,
}

impl MtkDeviceSession {
    // ── 工厂与访问器 ───────────────────────────────────────────────────────

    /// 打开设备并完成 BROM 握手 + 读 HW code。失败返回 Err。
    ///
    /// @param com_port    usbser 呈现的 COM 口（"COM7"）。必填 —— 它同时是
    ///                    LibUsb 直连失败后的回退目标，也是 DA 重新枚举时的定位锚点。
    /// @param cancel      取消信号
    /// @param prefer_usb  true（默认）= 先试 LibUsb 直连 bulk 通道，失败**自动回退**到
    ///                    上面那个 COM 口；false = 直接用串口（加这个参数之前的旧行为）。
    ///                    🔴 回退是默认且静默的：本构建不含 libusb，任何情况下都只写一行
    ///                    日志后落到串口，绝不直接判死。
    pub fn open_brom(
        com_port: &str,
        cancel: Option<Arc<AtomicBool>>,
        prefer_usb: bool,
    ) -> Result<Self> {
        Self::open_brom_with_baud(com_port, cancel, prefer_usb, None)
    }

    /// 同 [`open_brom`]，但可以指定 BROM 串口波特率。
    ///
    /// C++ 版把这个值做成「设置 › 刷机引擎 › 串口波特率（MTK 引导）」，
    /// 115200 / 460800 / 921600 三档：老平台在 921600 下握手会丢字节，需要降速。
    /// `None` = 沿用库默认（115200，见 `types::K_BROM_BAUD`）。
    pub fn open_brom_with_baud(
        com_port: &str,
        cancel: Option<Arc<AtomicBool>>,
        prefer_usb: bool,
        baud_rate: Option<u32>,
    ) -> Result<Self> {
        if cancel.as_ref().is_some_and(|c| c.load(Ordering::Acquire)) {
            return Err(Error::cancelled());
        }

        // ① LibUsb 直连（默认先试）。
        //
        // 为什么优先：串口走 usbser 驱动，COM 号会变、握手容易超时，
        // 而且设备从 BROM 跳 DA 时 COM 口会消失重建。LibUsb 按 VID/PID 认设备，稳得多。
        //
        // 但 LibUsb 失败**不允许**拖累以前能连的设备 —— 失败就回退串口（见下方 ②）。
        let mut usb_note = String::new();
        // UI 在设备没有 COM 口时会传 "USB:VID:PID:bus:port_path"。这是显式的
        // LibUsb 目标，不能因为本机没有 COMx 就当成「没有端口」直接放弃。
        let usb_selector = crate::device::parse_usb_port_selector(com_port);
        let wants_usb_selector = crate::device::is_usb_port_selector(com_port);
        // 🔴 `try_open_usb` 只在 `usb` feature 下存在（见 usb.rs 的 cfg 门）。
        //    不加 cfg 的话，纯 serial 构建连编译都过不了。
        #[cfg(feature = "usb")]
        if prefer_usb && crate::usb::compiled() {
            match Self::try_open_usb(com_port, usb_selector, cancel.clone()) {
                Ok(session) => return Ok(session),
                Err(e) => {
                    usb_note = e.message;
                }
            }
        }
        #[cfg(not(feature = "usb"))]
        if prefer_usb || wants_usb_selector {
            usb_note = "本构建未包含 libusb（需要 --features usb）".to_string();
        }

        if wants_usb_selector {
            return Err(Error::transport(format!(
                "已发现 MTK USB 设备 {com_port}，但 LibUsb 直连打不开：{usb_note}。\
                 请安装/切换为 MTK VCOM（usbser）驱动后重新插拔，或确认设备未被其他工具占用"
            )));
        }

        // ② 串口路径 —— 加 LibUsb 之前的老逻辑，行为一字未改。
        #[cfg(feature = "serial")]
        {
            if com_port.is_empty() {
                return Err(Error::invalid_input(
                    "没有可用的 MTK 通道：未指定 COM 口，且 LibUsb 直连在本构建中不可用",
                ));
            }
            let mut transport = crate::transport::SerialTransport::new(com_port, baud_rate);
            transport.open().map_err(|e| {
                let mut msg = e.message;
                if prefer_usb && !usb_note.is_empty() {
                    msg.push_str(&format!("；LibUsb 直连也不可用（{usb_note}）"));
                }
                Error::transport(msg)
            })?;
            let shared: SharedTransport = Arc::new(Mutex::new(transport));
            Ok(Self::from_shared_transport(shared, com_port, false, cancel)?)
        }
        #[cfg(not(feature = "serial"))]
        {
            let _ = &usb_note; // 供 serial 分支使用
            let _ = (com_port, cancel, baud_rate);
            Err(Error::new(
                ErrorKind::Unsupported,
                "本构建未启用 serial feature，无法打开 COM 口（请用 cargo build --features serial）",
            ))
        }
    }

    /// 尝试用 LibUsb 直连打开并握手。
    ///
    /// 找不到设备 / 被占用 / 握手失败都返回 Err，调用方据此回退串口。
    /// **不静默假成功**：LibUsb 任何一步失败都不会让上层以为连上了。
    #[cfg(all(feature = "usb", feature = "serial"))]
    fn try_open_usb(
        com_port: &str,
        selector: Option<(u16, u16, i32, i32)>,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<Self> {
        use crate::usb::UsbTransport;

        let (vid, pid, bus_number, port_path) = if let Some(selected) = selector {
            selected
        } else {
            // 没有显式 USB 选择器：按已知 VID/PID 枚举，BROM 优先，其次 Preloader，
            // 显式跳过 DA（那是上一轮已经引导过、需要重新插拔的状态）。
            let devices = crate::usb::list_mtk_devices();
            let com_pair = crate::device::scan_mtk_devices()
                .into_iter()
                .find(|d| !d.com_port.is_empty() && d.com_port.eq_ignore_ascii_case(com_port))
                .map(|d| (d.vid, d.pid));
            let mut candidates: Vec<_> = devices
                .iter()
                .filter(|d| {
                    let stage = crate::types::stage_from_vid_pid(d.vid, d.pid);
                    stage == crate::types::DeviceStage::Brom
                        || stage == crate::types::DeviceStage::Preloader
                })
                .collect();
            if let Some(pair) = com_pair {
                let matched: Vec<_> = candidates.iter().copied().filter(|d| (d.vid, d.pid) == pair).collect();
                if !matched.is_empty() {
                    candidates = matched;
                }
            }
            let target = candidates
                .iter()
                .find(|d| d.pid == 0x0003)
                .or_else(|| {
                    candidates.iter().find(|d| {
                        crate::types::stage_from_vid_pid(d.vid, d.pid)
                            == crate::types::DeviceStage::Preloader
                    })
                })
                .or_else(|| candidates.first())
                .ok_or_else(|| {
                    Error::new(
                        kun_core::ErrorKind::Transport,
                        "libusb 未发现可用的 MTK BROM/Preloader 设备（可能未进入引导模式，或被 usbser 驱动占用）",
                    )
                })?;
            (target.vid, target.pid, target.bus_number, target.port_path)
        };

        let mut usb = UsbTransport::new(vid, pid, bus_number, port_path);
        usb.open().map_err(|e| {
            Error::new(
                kun_core::ErrorKind::Transport,
                format!(
                    "LibUsb 打开 MTK 设备 0x{vid:04X}:0x{pid:04X}（bus {bus_number}, port {port_path:#X}）失败：{}",
                    e.message
                ),
            )
        })?;
        let summary = usb
            .endpoint_summary()
            .unwrap_or_else(|| "endpoint 未知".to_string());
        let shared: SharedTransport = Arc::new(Mutex::new(usb));
        let session = Self::from_shared_transport(shared, com_port, true, cancel)?;
        // 把「走的是 LibUsb」写进日志，用户能分清通道类型。
        session.log(
            "info",
            format!("已通过 LibUsb 直连建立通道（{summary}）"),
        );
        Ok(session)
    }

    /// 未编入 usb feature 时的占位：明确不可用。
    #[cfg(all(not(feature = "usb"), feature = "serial"))]
    fn try_open_usb(
        _com_port: &str,
        _selector: Option<(u16, u16, i32, i32)>,
        _cancel: Option<Arc<AtomicBool>>,
    ) -> Result<Self> {
        Err(Error::new(
            kun_core::ErrorKind::Unsupported,
            "本构建未包含 libusb（需要 --features usb）",
        ))
    }

    #[cfg(feature = "serial")]
    fn from_shared_transport(
        transport: SharedTransport,
        com_port: &str,
        using_usb: bool,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<Self> {
        let mut session = Self::new_empty(com_port, using_usb, cancel);
        let mut brom = BromSession::new(transport);
        if let Some(cancel) = session.cancel.clone() {
            brom.set_cancel_fn(cancel);
        }
        let log_slot = Arc::clone(&session.log_slot);
        let pending_logs = Arc::clone(&session.pending_logs);
        brom.set_log_fn(Arc::new(move |level, message| {
            let slot = log_slot.lock().unwrap_or_else(|p| p.into_inner());
            match slot.as_ref() {
                Some(f) => f(level, message),
                None => {
                    // set_log_fn 还没调用：先缓冲，等 set_log_fn 时补发（此前直接丢弃，
                    // 导致 BROM 握手/目标配置这些最关键的早期日志永远看不到）。
                    drop(slot);
                    pending_logs
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .push((level.to_string(), message.to_string()));
                }
            }
        }));
        // 0x2000/0x20FF/0x3000/0x6000 是 Preloader 口：它不响应「直接发 A0 0A」的
        // 标准 BROM 回显，必须先发一个 0xA0 唤醒（mtkclient run_handshake 口径）。
        // 有 COM 口的设备看扫描结果；USB 选择器直接解码 PID，不依赖一次额外枚举。
        let wake_preloader = if let Some((vid, pid, _, _)) =
            crate::device::parse_usb_port_selector(com_port)
        {
            crate::types::stage_from_vid_pid(vid, pid) == crate::types::DeviceStage::Preloader
        } else if com_port.is_empty() {
            false
        } else {
            crate::device::scan_mtk_devices()
                .into_iter()
                .find(|d| d.com_port.eq_ignore_ascii_case(com_port))
                .is_some_and(|d| d.stage == crate::types::DeviceStage::Preloader)
        };
        if wake_preloader {
            brom.handshake_preloader_wake()?;
        } else {
            brom.handshake()?;
        }
        let hw_code = brom.get_hw_code()?;
        session.hw_code = hw_code;
        session.brom = Some(brom);
        session.announce_channel();
        Ok(session)
    }

    /// 测试钩子：从注入的 BROM 会话构建（跳过 open_brom 的真实串口打开）。
    /// 仅供单元测试（内存假设备脚本）。
    #[cfg(any(feature = "serial", test))]
    #[doc(hidden)]
    pub fn from_brom_session_for_tests(brom: BromSession, hw_code: u16) -> Self {
        let mut session = Self::new_empty("MOCK", false, None);
        session.hw_code = hw_code;
        session.brom = Some(brom);
        session
    }

    #[cfg(any(feature = "serial", test))]
    fn new_empty(com_port: &str, using_usb: bool, cancel: Option<Arc<AtomicBool>>) -> Self {
        Self {
            brom: None,
            xflash: None,
            xml: None,
            da_ready: false,
            cancel,
            progress_slot: Arc::new(Mutex::new(None)),
            log_slot: Arc::new(Mutex::new(None)),
            com_port: com_port.to_string(),
            hw_code: 0,
            using_usb,
            usb_endpoint_summary: String::new(),
            usb_fallback_note: String::new(),
            pending_logs: Arc::new(Mutex::new(Vec::new())),
            packet_delay_ms: 0,
            da_transport_override: None,
        }
    }

    pub fn brom(&self) -> Option<&BromSession> {
        self.brom.as_ref()
    }

    pub fn xflash(&self) -> Option<&XflashSession> {
        self.xflash.as_ref()
    }

    pub fn xml(&self) -> Option<&XmlSession> {
        self.xml.as_ref()
    }

    /// 可变访问 XFlash 会话（刷写/读回/擦除作业用）。
    pub fn xflash_mut(&mut self) -> Option<&mut XflashSession> {
        self.xflash.as_mut()
    }

    /// 可变访问 XML 会话（XML DA 路径用）。
    pub fn xml_mut(&mut self) -> Option<&mut XmlSession> {
        self.xml.as_mut()
    }

    /// DA 高速通道是否就绪（XFlash 或 XML，任一条即可）。
    pub fn da_ready(&self) -> bool {
        if !self.da_ready {
            return false;
        }
        let xflash_ok = self.xflash.as_ref().is_some_and(XflashSession::is_usable);
        let xml_ok = self.xml.as_ref().is_some_and(XmlSession::is_usable);
        xflash_ok || xml_ok
    }

    pub fn hw_code(&self) -> u16 {
        self.hw_code
    }

    pub fn com_port(&self) -> &str {
        &self.com_port
    }

    /// 本次会话实际走的是哪条通道：true = LibUsb 直连 bulk，false = usbser/COM 口。
    pub fn using_usb(&self) -> bool {
        self.using_usb
    }

    /// 通道的人类可读名（日志 / 状态栏用）。
    pub fn channel_name(&self) -> String {
        if self.using_usb {
            if self.usb_endpoint_summary.is_empty() {
                "LibUsb 直连".to_string()
            } else {
                format!("LibUsb 直连（{}）", self.usb_endpoint_summary)
            }
        } else {
            format!("{}（usbser 115200 8N1）", self.com_port)
        }
    }

    fn cancelled(&self) -> bool {
        self.cancel.as_ref().is_some_and(|c| c.load(Ordering::Acquire))
    }

    fn log(&self, level: &str, message: impl AsRef<str>) {
        let message = message.as_ref();
        let slot = self.log_slot.lock().unwrap_or_else(|p| p.into_inner());
        match slot.as_ref() {
            Some(f) => f(level, message),
            None => {
                drop(slot);
                self.pending_logs
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .push((level.to_string(), message.to_string()));
            }
        }
    }

    #[cfg(feature = "serial")]
    fn announce_channel(&self) {
        let text = if self.using_usb {
            format!("MTK 通道：{} —— 直连 bulk 传输，跳过 usbser", self.channel_name())
        } else if self.usb_fallback_note.is_empty() {
            format!("MTK 通道：{}", self.channel_name())
        } else {
            format!(
                "MTK 通道：{} —— LibUsb 直连不可用（{}），已回退到 COM 口",
                self.channel_name(),
                self.usb_fallback_note
            )
        };
        self.log("info", text);
    }

    pub fn set_cancel_fn(&mut self, cancel: Arc<AtomicBool>) {
        self.cancel = Some(cancel.clone());
        if let Some(brom) = self.brom.as_mut() {
            brom.set_cancel_fn(cancel.clone());
        }
        if let Some(xflash) = self.xflash.as_mut() {
            xflash.set_cancel_fn(cancel.clone());
        }
        if let Some(xml) = self.xml.as_mut() {
            xml.set_cancel_fn(cancel);
        }
    }

    /// 设置进度回调（DA 上传/下载期间）：(已完成字节, 总字节)。
    pub fn set_progress_fn(&mut self, progress: ProgressFn) {
        *self.progress_slot.lock().unwrap_or_else(|p| p.into_inner()) = Some(progress);
    }

    /// 设置传输包间隔（兼容模式 = 3ms）。写入 BROM 与 DA 两条串口通道。
    ///
    /// 兼容模式的目的是「老 BROM / 劣质线材连续满速写入会丢包」：这条链路只影响
    /// 串口写后的节流，不动协议帧本身。`SerialTransport` 在 feature `serial` 下才有，
    /// 未编入时这里退化成空操作（与库的其它串口能力一致）。
    pub fn set_packet_delay_ms(&mut self, delay_ms: u64) {
        self.packet_delay_ms = delay_ms;
        // XFlash / XML 会话与 BROM 共享同一个 SharedTransport，写在这里对两条路都生效。
        if let Some(brom) = self.brom.as_ref() {
            crate::transport::lock_transport(&brom.transport()).set_packet_delay_ms(delay_ms);
        }
        if let Some(xflash) = self.xflash.as_ref() {
            crate::transport::lock_transport(&xflash.transport()).set_packet_delay_ms(delay_ms);
        }
        if let Some(xml) = self.xml.as_ref() {
            crate::transport::lock_transport(&xml.transport()).set_packet_delay_ms(delay_ms);
        }
    }

    /// 设置日志回调：(level, message)。set_log_fn 之前产生的行会先补发。
    pub fn set_log_fn(&mut self, log: LogFn) {
        let pending: Vec<(String, String)> = {
            let mut slot = self.pending_logs.lock().unwrap_or_else(|p| p.into_inner());
            std::mem::take(&mut *slot)
        };
        for (level, message) in &pending {
            log(level, message);
        }
        *self.log_slot.lock().unwrap_or_else(|p| p.into_inner()) = Some(log);
    }

    /// 测试钩子：下一次 reopen_da_transport 直接用该 transport 作为 DA 通道，
    /// 跳过「重新枚举 DA 口」的扫描。仅供单元测试（模拟"DA 起来了"）。
    #[doc(hidden)]
    pub fn set_da_transport_override(&mut self, tp: SharedTransport) {
        self.da_transport_override = Some(tp);
    }

    /// 从 preloader 镜像里抠出 DRAM 参数（MTK_BLOADER_INFO_v* / MTK_BIN 段）。
    /// 抠不出来返回空（调用方只警告，不判死）。
    pub fn extract_emi(preloader: &[u8]) -> Vec<u8> {
        extract_emi_from_preloader(preloader)
    }

    // ── DA 引导 ────────────────────────────────────────────────────────────

    /// 完整引导 DA（**二进制 XFlash** 路径）。
    /// 成功后 xflash() 是 Some；失败后会话被整体丢弃（必须重新连接）。
    pub fn boot_da(&mut self, da_path: &Path, preloader_path: Option<&Path>) -> Result<()> {
        if self.brom.is_none() {
            return Err(Error::transport("BROM 会话不存在"));
        }
        if self.cancelled() {
            return Err(Error::cancelled());
        }
        if self.da_ready() {
            return Ok(());
        }
        if self.xflash.is_some() || self.xml.is_some() {
            // 🔴 这里**必须**硬失败，不能"再试一次"：一旦 JUMP_DA 成功，原来的 BROM
            //    RAW 通道就已经交给了设备侧的 DA，主机侧那条 transport 的帧边界不再
            //    可信。正确恢复路径是丢掉这个会话、重新发现端口、从 BROM 重来。
            return Err(Error::protocol(
                "DA 会话已失效且原 BROM 通道不可复用：请把设备重新插拔回 BROM（关机后按住音量键插入），再重新连接",
            ));
        }

        let result = self.boot_da_inner(da_path, preloader_path);        if result.is_err() {
            self.teardown_after_failed_boot();
        }
        result
    }

    fn boot_da_inner(&mut self, da_path: &Path, preloader_path: Option<&Path>) -> Result<()> {
        // ① 解析 DA 文件并选条目（与 boot_da_xml 共用）
        let (entries, entry_index) = self.pick_da_entry(da_path)?;
        let da2 = entries[entry_index]
            .da2()
            .ok_or_else(|| Error::protocol("DA 条目缺少 region[2]（DA2）"))?;

        self.upload_da1_and_jump(da_path, &entries[entry_index])?;

        // ③ DA2 握手（XFlash 二进制路径）
        let brom_transport = self.brom.as_ref().expect("BROM 存在").transport();
        let mut xflash = XflashSession::new(brom_transport);
        if let Some(cancel) = self.cancel.clone() {
            xflash.set_cancel_fn(cancel);
        }
        let progress_slot = Arc::clone(&self.progress_slot);
        xflash.set_progress_fn(Arc::new(move |done, total| {
            if let Some(f) = progress_slot.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
                f(done, total);
            }
        }));
        let log_slot = Arc::clone(&self.log_slot);
        xflash.set_log_fn(Arc::new(move |level, message| {
            if let Some(f) = log_slot.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
                f(level, message);
            }
        }));
        self.xflash = Some(xflash);

        self.xflash.as_mut().expect("xflash 存在").wait_da_ready()?;
        self.xflash.as_mut().expect("xflash 存在").handshake_stage2()?;

        // ④ connection agent：BROM 起 DA 时需要 DRAM 参数
        let agent = self.xflash.as_ref().expect("xflash 存在").get_connection_agent()?;
        self.log(
            "info",
            format!("DA 连接代理：{}", if agent.is_empty() { "(空)" } else { &agent }),
        );
        if agent == "brom" {
            let mut emi = Vec::new();
            if let Some(path) = preloader_path {
                if let Ok(bytes) = std::fs::read(path) {
                    emi = extract_emi_from_preloader(&bytes);
                }
            }
            if !emi.is_empty() {
                self.xflash.as_ref().expect("xflash 存在").send_emi(&emi)?;
            } else {
                self.log(
                    "warning",
                    "该平台需要 EMI（DRAM 参数），但没从 preloader 里抠出来 —— 请在 scatter 里为 PRELOADER 分区指上正确的 preloader 镜像后重试",
                );
            }
        }

        // ⑥ 读 DA2 并 BOOT_TO（尾部签名要去掉，参考实现 daconfig.da2 同口径）
        let da2_addr = da2.start_addr;
        let da2_sig = da2.sig_len;
        let mut da2_data = read_region(da_path, da2)?;
        if da2_sig > 0 && (da2_sig as u64) < da2_data.len() as u64 {
            da2_data.truncate(da2_data.len() - da2_sig as usize);
        }
        self.log(
            "info",
            format!("正在引导 DA2（{} 字节 → 0x{da2_addr:08X}）", da2_data.len()),
        );
        self.xflash
            .as_ref()
            .expect("xflash 存在")
            .boot_to(da2_addr, &da2_data, 500)?;

        // ⑦ SLA 状态
        if let Ok(sla) = self.xflash.as_ref().expect("xflash 存在").sla_enabled_status() {
            if sla {
                self.log(
                    "warning",
                    "设备报告 DA SLA 已启用 —— 本实现不执行 SLA 签名握手，若后续读写返回 Security 域错误，即为此因，需换用已解锁/免 SLA 的 DA",
                );
            }
        }

        self.xflash.as_ref().expect("xflash 存在").set_reset_key(0x68)?; // 默认复位键
        self.xflash.as_ref().expect("xflash 存在").set_checksum_level(0x0)?; // 与原实现相同的校验级别
        if let Ok(da_version) = self.xflash.as_ref().expect("xflash 存在").get_da_version() {
            if !da_version.is_empty() {
                self.log("info", format!("DA 版本：{da_version}"));
            }
        }
        if self.cancelled() {
            return Err(Error::cancelled());
        }
        self.da_ready = true;
        self.log("success", "DA 已就绪，可以开始刷写 / 读回");
        Ok(())
    }

    /// 引导 DA 的 **XML（文本）** 路径：上传 DA1 并跳转，然后建立 XmlSession。
    /// 成功后 xml() 是 Some；与 boot_da 一样，失败后会话被整体丢弃。
    pub fn boot_da_xml(&mut self, da_path: &Path, preloader_path: Option<&Path>) -> Result<()> {
        if self.brom.is_none() {
            return Err(Error::transport("BROM 会话不存在"));
        }
        if self.cancelled() {
            return Err(Error::cancelled());
        }
        // XML DA 路径不从 preloader 抠 EMI：SET-RUNTIME-PARAMETER 的
        // initialize_dram=YES 指示 DA 自行完成 DRAM 初始化。
        let _ = preloader_path;
        // 两条 DA 通道互斥：已经有一条活着的会话时不能再引导第二条。
        if self.xflash.is_some() || self.xml.is_some() {
            return Err(Error::protocol(format!(
                "已存在 DA 会话（{}）：同一台设备只能有一条 DA 通道，请先断开重连再切换到另一种形态",
                if self.xflash.is_some() { "XFlash" } else { "XML" }
            )));
        }

        let result = self.boot_da_xml_inner(da_path);
        if result.is_err() {
            self.teardown_after_failed_boot();
        }
        result
    }

    fn boot_da_xml_inner(&mut self, da_path: &Path) -> Result<()> {
        // ① + ②：解析 DA、选条目、上传 DA1、JUMP_DA、换到 DA 口。
        let (entries, entry_index) = self.pick_da_entry(da_path)?;
        let entry = &entries[entry_index];
        self.upload_da1_and_jump(da_path, entry)?;

        // ③ 文本 DA 的上线流程（协议事实，独立实现）：
        //    设备自动先发 `CMD:START` 上线宣告帧（对应 XFlash 的 1 字节 0xC0），主机 ACK；
        //    然后 SET-RUNTIME-PARAMETER / HOST-SUPPORTED-COMMANDS / NOTIFY-INIT-HW / SET-HOST-INFO。
        let brom_transport = self.brom.as_ref().expect("BROM 存在").transport();
        let mut xml = XmlSession::new(brom_transport);
        if let Some(cancel) = self.cancel.clone() {
            xml.set_cancel_fn(cancel);
        }
        let log_slot = Arc::clone(&self.log_slot);
        xml.set_log_fn(Arc::new(move |level, message| {
            if let Some(f) = log_slot.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
                f(level, message);
            }
        }));
        self.xml = Some(xml);

        let (announcement, da2_note) = {
            let xml = self.xml.as_mut().expect("xml 存在");
            let mut da = XmlDa::new(xml);

            let announcement = da.wait_for_start_announcement()?;
            da.set_runtime_parameter(true)?;
            let capability = XmlDa::xml_host_capability();
            da.announce_host_capabilities(&capability)?;
            da.notify_init_hw()?;
            da.set_host_info(&format_utc_now_compact())?;

            // ④ 读 DA2、裁掉尾部签名（与 XFlash 路径同一套口径）
            let da2 = entries[entry_index]
                .da2()
                .ok_or_else(|| Error::protocol("DA 条目缺少 region[2]（DA2）"))?;
            let mut da2_data = read_region(da_path, da2)?;
            if da2.sig_len > 0 && (da2.sig_len as u64) < da2_data.len() as u64 {
                da2_data.truncate(da2_data.len() - da2.sig_len as usize);
            }
            let da2_len = da2_data.len();
            let da2_addr = da2.start_addr;
            da.boot_to_xml(da2_addr as u64, &da2_data)?;

            // ⑤ stage-2 会话初始化（与 stage-1 后半段同一串）
            da.announce_host_capabilities(&XmlDa::xml_host_capability())?;
            da.notify_init_hw()?;
            (announcement, format!("正在引导 DA2（{da2_len} 字节 → 0x{da2_addr:08X}）"))
        };
        self.log("info", format!("文本 DA 上线宣告：{}", announcement.chars().take(160).collect::<String>()));
        self.log("info", da2_note);

        if self.cancelled() {
            return Err(Error::cancelled());
        }
        self.da_ready = true;
        self.log("success", "XML DA 已就绪，可以开始刷写 / 读回");
        Ok(())
    }

    /// 解析 DA 文件并选条目（boot_da / boot_da_xml 共用）。
    fn pick_da_entry(&self, da_path: &Path) -> Result<(Vec<DaEntry>, usize)> {
        let entries = parse_da_file(da_path)
            .map_err(|e| Error::protocol(format!("解析 DA 文件失败：{}", e.message)))?;
        let entry = pick_for_hw_code(&entries, self.hw_code)?;
        let entry_index = entries
            .iter()
            .position(|e| std::ptr::eq(e, entry))
            .ok_or_else(|| Error::protocol("选 DA 条目：内部下标越界"))?;

        let da1 = entry.da1().ok_or_else(|| Error::protocol("DA 条目缺少 region[1]（DA1）"))?;
        let da2 = entry.da2().ok_or_else(|| Error::protocol("DA 条目缺少 region[2]（DA2）"))?;
        self.log(
            "info",
            format!(
                "选用 DA 条目 hw=0x{:04X} hwver=0x{:04X} swver=0x{:04X}（DA1 @0x{:08X} / DA2 @0x{:08X}）{}",
                entry.hw_code,
                entry.hw_version,
                entry.sw_version,
                da1.start_addr,
                da2.start_addr,
                if entry.v6 { " [v6]" } else { "" }
            ),
        );
        Ok((entries, entry_index))
    }

    /// 上传 DA1 + JUMP_DA + 换到 DA 口（两条路径的前半段完全一样）。
    fn upload_da1_and_jump(&mut self, da_path: &Path, entry: &DaEntry) -> Result<()> {
        // 只读预诊断：目标配置位（GET_TARGET_CONFIG，0xD8）。失败不致命——
        // 老 BROM 可能不支持此命令，刷机继续；真正由它拦住的，是「SLA 置位却
        // 没有签名 DA」这种场景。
        if let Some(brom) = self.brom.as_ref() {
            match brom.get_target_config() {
                Ok((target_config, _status)) => {
                    let mut bits = Vec::new();
                    if target_config & 0x0000_0001 != 0 { bits.push("SBC"); }
                    if target_config & 0x0000_0002 != 0 { bits.push("SLA"); }
                    if target_config & 0x0000_0004 != 0 { bits.push("DAA"); }
                    if target_config & 0x0000_0008 != 0 { bits.push("EPP"); }
                    if target_config & 0x0000_0010 != 0 { bits.push("CERT"); }
                    if target_config & 0x0000_0020 != 0 { bits.push("MEMREAD"); }
                    if target_config & 0x0000_0040 != 0 { bits.push("MEMWRITE"); }
                    if target_config & 0x0000_0080 != 0 { bits.push("CMD_C8"); }
                    self.log(
                        "info",
                        format!(
                            "目标配置 = 0x{:08X}（{}）",
                            target_config,
                            if bits.is_empty() { "无安全限制".to_string() } else { bits.join("+") }
                        ),
                    );
                    if target_config & 0x0000_0002 != 0 {
                        self.log(
                            "warning",
                            "设备报告 SLA 已启用 —— 本实现不执行 SLA 签名前置。若 SEND_DA 阶段失败并返回 0x1D0D，即为此因；需要带签名的 DA 或已解锁（消除 SLA）的设备",
                        );
                    }
                    if target_config & 0x0000_0004 != 0 {
                        self.log("warning", "设备报告 DAA（设备认证）已启用 —— 未认证的 DA 会被拒绝");
                    }
                }
                Err(e) => {
                    self.log("info", format!("目标配置读取失败（不影响刷机）：{}", e.message));
                }
            }
        }

        let da1 = entry.da1().ok_or_else(|| Error::protocol("DA 条目缺少 region[1]（DA1）"))?;
        let da1_data = read_region(da_path, da1)?;
        let sig_len = da1.sig_len;
        let start_addr = da1.start_addr;

        let brom = self.brom.as_mut().expect("BROM 存在");
        brom.send_da(start_addr, &da1_data, sig_len)?;
        brom.jump_da(start_addr)?;

        // JUMP_DA 之后设备会以 PID 0x2001 重新枚举 —— 换口是两条 DA 路径共有的。
        self.reopen_da_transport()
    }

    /// JUMP_DA 之后设备通常以 PID 0x2001 重新枚举（Windows 下 usbser 重新绑定，
    /// COM 口号常常会变）。这里只有**确认 DA 真的起来了**才允许继续。
    fn reopen_da_transport(&mut self) -> Result<()> {
        // 测试钩子：直接替换为注入的 DA 通道（跳过扫描等待）。
        if let Some(tp) = self.da_transport_override.take() {
            if let Some(brom) = self.brom.as_mut() {
                brom.replace_transport(tp);
            }
            self.using_usb = false;
            self.log("success", "设备已切到 DA 通道（测试注入）");
            return Ok(());
        }

        if self.brom.is_none() {
            return Err(Error::transport("BROM 会话不存在"));
        }
        let old_port = self.com_port.clone();
        let was_usb = self.using_usb;

        #[cfg(feature = "serial")]
        {
            // DA 重新枚举在 Windows 上偏慢：轮询 60 × 150ms ≈ 9s（老平台跳口尤其慢）。
            let mut live_da: Option<MtkUsbDevice> = None;
            #[cfg(feature = "usb")]
            let mut live_usb_da: Option<crate::device::MtkUsbTarget> = None;
            let mut saw_da_without_port = false;
            for _ in 0..DA_POLL_ROUNDS {
                if self.cancelled() {
                    return Err(Error::cancelled());
                }
                for device in device::scan_mtk_devices() {
                    if device.stage != DeviceStage::Da {
                        continue;
                    }
                    if device.com_port.is_empty() {
                        // USB-only 的 DA 候选由下面 LibUsb 轮询直接打开；只有确实是
                        // 旧式无 COM 且非 USB 选择器的设备才记为「无端口」。
                        if !device::is_usb_port_selector(&device.device_path) {
                            saw_da_without_port = true;
                        }
                        continue;
                    }
                    live_da = Some(device);
                    break;
                }
                #[cfg(feature = "usb")]
                if was_usb || live_da.is_none() {
                    let targets = device::scan_mtk_usb_targets();
                    if let Some(target) =
                        device::select_mtk_usb_target(&targets, DeviceStage::Da)
                    {
                        live_usb_da = Some(target.clone());
                    }
                }
                let usb_ready = {
                    #[cfg(feature = "usb")]
                    { was_usb && live_usb_da.is_some() }
                    #[cfg(not(feature = "usb"))]
                    { false }
                };
                if usb_ready || live_da.is_some() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(DA_POLL_INTERVAL_MS));
            }

            // 原来从 LibUsb 直连进来的会话（无 COM 口），JUMP_DA 后也必须继续走
            // LibUsb 重新枚举 0x2001；旧代码只轮询 COM，必然报「没有等到 DA 口」。
            #[cfg(feature = "usb")]
            if (was_usb || live_da.is_none()) && live_usb_da.is_some() {
                let target = live_usb_da.take().expect("已确认存在");
                let mut usb = crate::usb::UsbTransport::new(
                    target.vid,
                    target.pid,
                    target.bus_number,
                    target.port_path,
                );
                usb.open().map_err(|e| {
                    Error::transport(format!(
                        "打开 DA USB 通道 0x{:04X}:0x{:04X} 失败：{}",
                        target.vid, target.pid, e.message
                    ))
                })?;
                let summary = usb
                    .endpoint_summary()
                    .unwrap_or_else(|| "endpoint 未知".to_string());
                let shared: SharedTransport = Arc::new(Mutex::new(usb));
                if let Some(brom) = self.brom.as_mut() {
                    brom.replace_transport(shared);
                }
                self.com_port = device::usb_port_selector(
                    target.vid,
                    target.pid,
                    target.bus_number,
                    target.port_path,
                );
                self.using_usb = true;
                self.usb_endpoint_summary = summary.clone();
                self.log(
                    "success",
                    format!(
                        "设备已切到 DA USB 通道（PID 0x{:04X}，{}）",
                        target.pid, summary
                    ),
                );
                return Ok(());
            }

            if let Some(da) = live_da {
                let same_port =
                    !old_port.is_empty() && da.com_port.eq_ignore_ascii_case(&old_port);
                let mut transport = crate::transport::SerialTransport::new(&da.com_port, None);
                // 兼容模式包间隔要带到新开的 DA 口上（BROM 上的设置不会自动跟随新通道）。
                transport.packet_delay_ms = self.packet_delay_ms;
                transport.open().map_err(|e| {
                    Error::transport(format!("打开 DA 口 {} 失败：{}", da.com_port, e.message))
                })?;
                let shared: SharedTransport = Arc::new(Mutex::new(transport));
                if let Some(brom) = self.brom.as_mut() {
                    brom.replace_transport(shared);
                }
                self.com_port = da.com_port.clone();
                self.using_usb = false;
                self.usb_endpoint_summary.clear();
                self.log(
                    "success",
                    format!(
                        "设备已切到 DA 口 {}（PID 0x{:04X}）{}",
                        da.com_port,
                        da.pid,
                        if same_port { "（未换口号，已重新打开）" } else { "" }
                    ),
                );
                return Ok(());
            }

            // 没等到任何 DA 口：最后再判一次现状，给出**能执行**的结论。
            let old_port_still_brom = device::scan_mtk_devices().iter().any(|d| {
                d.com_port.eq_ignore_ascii_case(&old_port)
                    && (d.stage == DeviceStage::Brom || d.stage == DeviceStage::Preloader)
            });
            if was_usb && old_port.is_empty() {
                return Err(Error::transport(
                    "跳转 DA 后没有等到 DA 设备（PID 0x2001）：libusb 侧没看到它，说明设备掉线或驱动重新绑定失败。请重新插拔进入 BROM 后重试",
                ));
            }
            if saw_da_without_port {
                return Err(Error::transport(
                    "设备已进入 DA（PID 0x2001）但没有分到 COM 口，LibUsb 也打不开：请检查 MTK USB 驱动（设备管理器里不应有感叹号）后重新插拔重试",
                ));
            }
            if old_port_still_brom {
                return Err(Error::transport(
                    "跳转 DA 后没有等到 DA 口（PID 0x2001）。请重新插拔进入 BROM 后重试",
                ));
            }
            Err(Error::transport(format!(
                "跳转 DA 后没有等到 DA 口（PID 0x2001），原口 {old_port} 上也没有 DA 设备。请重新插拔进入 BROM 后重试"
            )))
        }

        #[cfg(not(feature = "serial"))]
        {
            // 未启用 serial feature：本机构建枚举不到任何 COM 口，无法重开 DA 通道。
            // 明确返回 Unsupported，不假装成功。
            let _ = (&old_port, was_usb);
            Err(Error::new(
                ErrorKind::Unsupported,
                "无法重新枚举 DA 口：本构建未启用 serial feature（DA 重新枚举需要 serialport）",
            ))
        }
    }

    /// 把两个会话都销毁（失败/取消后的清理顺序：先 DA 会话，后 BROM）。
    fn teardown_after_failed_boot(&mut self) {
        self.xflash = None;
        self.xml = None;
        self.brom = None;
        self.da_ready = false;
        self.log(
            "warning",
            "MTK 会话已释放，禁止复用失败/取消后的 RAW 通道；请重新连接设备",
        );
    }
}

/// UTC 时间 → "yyyyMMddTHHmmss"（DA 的 SET-HOST-INFO 时间戳，DA 只用于日志/回溯）。
/// 不用 chrono —— 自带 civil-from-days 换算（Howard Hinnant 算法）。
pub fn format_utc_now_compact() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    format_utc_compact(secs)
}

/// 与 format_utc_now_compact 同格式，但取指定的 Unix 秒（测试用）。
pub fn format_utc_compact(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let secs_of_day = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;
    format!("{y:04}{m:02}{d:02}T{hour:02}{minute:02}{second:02}")
}

/// 1970-01-01 起的天数 → (年, 月, 日)（Howard Hinnant 的 civil_from_days 算法）。
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097); // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32; // [1, 12]
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_compact_formats_epoch_and_known_date() {
        assert_eq!(format_utc_compact(0), "19700101T000000");
        assert_eq!(format_utc_compact(1_700_000_000), "20231114T221320");
        assert_eq!(format_utc_compact(951_782_400), "20000229T000000"); // 2000-02-29 闰日
    }

    #[test]
    fn extract_emi_reexport_matches_daconfig() {
        let blob = b"MTK_BLOADER_INFO_v1 dram params";
        assert_eq!(MtkDeviceSession::extract_emi(blob), blob.to_vec());
        assert!(MtkDeviceSession::extract_emi(b"garbage").is_empty());
    }

    #[test]
    fn new_session_is_not_da_ready() {
        let session = MtkDeviceSession::new_empty("COM1", false, None);
        assert!(!session.da_ready());
        assert_eq!(session.hw_code(), 0);
        assert_eq!(session.com_port(), "COM1");
        assert_eq!(session.channel_name(), "COM1（usbser 115200 8N1）");
    }

    #[test]
    fn progress_and_log_slots_fanout_to_closures() {
        let mut session = MtkDeviceSession::new_empty("COM1", false, None);
        let log_hits = Arc::new(Mutex::new(Vec::new()));
        let log_hits2 = Arc::clone(&log_hits);
        session.set_log_fn(Arc::new(move |level, message| {
            log_hits2.lock().unwrap().push((level.to_string(), message.to_string()));
        }));
        session.log("info", "hello");
        let hits = log_hits.lock().unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0], ("info".to_string(), "hello".to_string()));
    }

    // ── 全流程 bootDa 内存设备脚本测试 ─────────────────────────────────────
    //
    // 脚本化一个「BROM 假设备」与一个「DA 假设备」，逐字节回放 C++ 版 MtkDeviceSession::bootDa
    // 的整条引导链：target config → SEND_DA → JUMP_DA → 换 DA 通道（测试注入）→
    // waitDaReady(0xC0) → handshakeStage2(SYNC/ENV/HW_INIT/包长) → GET_CONNECTION_AGENT
    // → BOOT_TO(DA2) → sla/resetkey/checksum/daversion。最终 da_ready() 必须为 true。

    const K_MAGIC: u32 = 0xFEEEEEEF;

    fn xstatus(value: u32) -> Vec<u8> {
        let mut out = K_MAGIC.to_le_bytes().to_vec();
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&4u32.to_le_bytes());
        out.extend_from_slice(&value.to_le_bytes());
        out
    }

    fn xdata(payload: &[u8]) -> Vec<u8> {
        let mut out = K_MAGIC.to_le_bytes().to_vec();
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(payload);
        out
    }

    /// 构造最小 v6 DA 文件：1 个条目（hw_code = 0x6781）+ DA1(0x40001000) + DA2(0x40020000)。
    /// 返回 (文件字节, da1, da2)。
    fn build_test_da() -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        let da1_body = vec![0x11u8; 32];
        let da1_sig = vec![0x5Au8; 8];
        let mut da1 = da1_body;
        da1.extend_from_slice(&da1_sig);
        let da2_body = vec![0x22u8; 48];
        let da2_sig = vec![0xA5u8; 4];
        let mut da2 = da2_body;
        da2.extend_from_slice(&da2_sig);

        let entry_size = crate::types::K_DA_ENTRY_SIZE as usize;
        let table_offset = crate::types::K_DA_ENTRY_TABLE_OFFSET as usize;
        let mut file = vec![0u8; table_offset + entry_size];
        file[..b"MTK_DA_v6 test".len()].copy_from_slice(b"MTK_DA_v6 test");
        file[0x68..0x6C].copy_from_slice(&1u32.to_le_bytes());

        let payload_base = file.len();
        let da1_buf = payload_base;
        let da2_buf = payload_base + da1.len();
        file.extend_from_slice(&da1);
        file.extend_from_slice(&da2);

        let mut entry = vec![0u8; entry_size];
        entry[0x00..0x02].copy_from_slice(&crate::types::K_DA_ENTRY_MAGIC.to_le_bytes());
        entry[0x02..0x04].copy_from_slice(&0x6781u16.to_le_bytes()); // hw_code
        entry[0x06..0x08].copy_from_slice(&0x8000u16.to_le_bytes()); // hw_version
        entry[0x08..0x0A].copy_from_slice(&0x0100u16.to_le_bytes()); // sw_version
        entry[0x12..0x14].copy_from_slice(&0x0003u16.to_le_bytes()); // region 数 = 3
        let mut put_region = |index: usize, buf: u32, len: u32, addr: u32, sig: u32| {
            let base = 0x14 + index * 20;
            entry[base..base + 4].copy_from_slice(&buf.to_le_bytes());
            entry[base + 4..base + 8].copy_from_slice(&len.to_le_bytes());
            entry[base + 8..base + 12].copy_from_slice(&addr.to_le_bytes());
            entry[base + 12..base + 16].copy_from_slice(&0u32.to_le_bytes());
            entry[base + 16..base + 20].copy_from_slice(&sig.to_le_bytes());
        };
        put_region(0, 0, 0, 0, 0);
        put_region(1, da1_buf as u32, da1.len() as u32, 0x4000_1000, da1_sig.len() as u32);
        put_region(2, da2_buf as u32, da2.len() as u32, 0x4002_0000, da2_sig.len() as u32);
        file[table_offset..table_offset + entry_size].copy_from_slice(&entry);
        (file, da1, da2)
    }

    #[test]
    fn boot_da_full_flow_against_memory_devices() {
        use crate::brom::BromSession;
        use crate::transport::{MockTransport, shared_transport};

        let (da_bytes, da1, _da2) = build_test_da();
        let da_path = std::env::temp_dir().join(format!("kun_mtk_boot_{}_da.bin", std::process::id()));
        std::fs::write(&da_path, &da_bytes).unwrap();
        let expected_checksum = BromSession::da_checksum(&da1);

        // ── BROM 假设备脚本 ──────────────────────────────────────────────
        let mut script_brom: Vec<u8> = Vec::new();
        // get_target_config: echo(D8) + 6 字节应答（cfg=0 / status=0）
        script_brom.push(0xD8);
        script_brom.extend_from_slice(&[0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
        // send_da: echo(D7) + echo(addr BE) + echo(len BE) + echo(sig_len BE) + status(0)
        script_brom.push(0xD7);
        script_brom.extend_from_slice(&0x4000_1000u32.to_be_bytes());
        script_brom.extend_from_slice(&(da1.len() as u32).to_be_bytes());
        script_brom.extend_from_slice(&8u32.to_be_bytes()); // sig_len = 8
        script_brom.extend_from_slice(&[0x00, 0x00]); // status ≤ 0xFF
        // upload 数据 + 空写之后读回 (checksum BE, status BE)
        script_brom.extend_from_slice(&expected_checksum.to_be_bytes());
        script_brom.extend_from_slice(&[0x00, 0x00]);
        // jump_da: echo(D5) + addr 回显(dword) + status(0)
        script_brom.push(0xD5);
        script_brom.extend_from_slice(&0x4000_1000u32.to_be_bytes());
        script_brom.extend_from_slice(&[0x00, 0x00]);

        let mock_brom = MockTransport::with_rx(&script_brom);
        let mock_brom_handle = mock_brom.clone();
        let brom = BromSession::new(shared_transport(mock_brom));
        let mut session = MtkDeviceSession::from_brom_session_for_tests(brom, 0x6781);

        // ── DA 假设备脚本（jump 后以 PID 0x2001 重新枚举，测试里注入这个通道）──
        let mut script_da: Vec<u8> = Vec::new();
        script_da.push(0xC0); // wait_da_ready：DA1 上线先发 0xC0
        script_da.extend_from_slice(&xstatus(0)); // setup_env send_param
        script_da.extend_from_slice(&xstatus(0)); // setup_hw_init send_param
        script_da.extend_from_slice(&xdata(&crate::types::K_XFLASH_SYNC_SIGNAL.to_le_bytes())); // SYNC 应答
        script_da.extend_from_slice(&xstatus(0)); // GET_PACKET_LENGTH → DEVICE_CTRL
        script_da.extend_from_slice(&xstatus(0)); // → 子命令状态
        let mut pktlen = 0x0000_1000u32.to_le_bytes().to_vec(); // 写 4096B
        pktlen.extend_from_slice(&0x0000_1000u32.to_le_bytes()); // 读 4096B
        script_da.extend_from_slice(&xdata(&pktlen));
        script_da.extend_from_slice(&xstatus(0)); // get_packet_length 收尾状态
        script_da.extend_from_slice(&xstatus(0)); // GET_CONNECTION_AGENT → DEVICE_CTRL
        script_da.extend_from_slice(&xstatus(0)); // → 子命令状态
        script_da.extend_from_slice(&xdata(b"preloader")); // connection agent
        script_da.extend_from_slice(&xstatus(0)); // get_connection_agent 收尾状态
        script_da.extend_from_slice(&xstatus(0)); // BOOT_TO s1
        script_da.extend_from_slice(&xstatus(0)); // send_data 状态
        script_da.extend_from_slice(&xstatus(0)); // boot_to 收尾状态（0 = OK）
        script_da.extend_from_slice(&xstatus(0)); // SLA → DEVICE_CTRL
        script_da.extend_from_slice(&xstatus(0)); // → 子命令状态
        script_da.extend_from_slice(&xdata(&[0x00])); // sla = false
        script_da.extend_from_slice(&xstatus(0)); // sla 收尾状态
        script_da.extend_from_slice(&xstatus(0)); // SET_RESET_KEY → DEVICE_CTRL
        script_da.extend_from_slice(&xstatus(0)); // → 子命令状态
        script_da.extend_from_slice(&xstatus(0)); // reset key send_param 状态
        script_da.extend_from_slice(&xstatus(0)); // SET_CHECKSUM_LEVEL → DEVICE_CTRL
        script_da.extend_from_slice(&xstatus(0)); // → 子命令状态
        script_da.extend_from_slice(&xstatus(0)); // checksum send_param 状态
        script_da.extend_from_slice(&xstatus(0)); // GET_DA_VERSION → DEVICE_CTRL
        script_da.extend_from_slice(&xstatus(0)); // → 子命令状态
        script_da.extend_from_slice(&xdata(b"XFLASH-9.9")); // DA 版本
        script_da.extend_from_slice(&xstatus(0)); // get_da_version 收尾状态

        let mock_da = MockTransport::with_rx(&script_da);
        let mock_da_handle = mock_da.clone();
        session.set_da_transport_override(shared_transport(mock_da));

        session.boot_da(&da_path, None).unwrap();
        assert!(session.da_ready(), "DA 应就绪");
        assert!(session.xflash().is_some());
        assert!(session.brom().is_some());
        let tx1 = mock_brom_handle.written();
        assert_eq!(tx1[0], 0xD8); // 第一条是 GET_TARGET_CONFIG（只读诊断）
        assert_eq!(tx1[1], 0xD7); // 随后才是 SEND_DA
        assert!(tx1.contains(&0xD5)); // JUMP_DA 字也发了
        let tx2 = mock_da_handle.written();
        // DA 通道上必须看到 SYNC 包（0x434E5953 小端 = 53 59 4E 43）
        assert!(tx2.windows(4).any(|w| w == [0x53, 0x59, 0x4E, 0x43]));
        // boot_to 上传的是去尾签名后的 DA2（48 字节 0x22）
        assert!(tx2.windows(48).any(|w| w == [0x22u8; 48]));

        std::fs::remove_file(&da_path).ok();
    }

    #[test]
    fn boot_da_fails_on_sla_device_and_tears_down() {
        use crate::brom::BromSession;
        use crate::transport::{MockTransport, shared_transport};

        let (da_bytes, da1, _da2) = build_test_da();
        let da_path = std::env::temp_dir().join(format!("kun_mtk_boot_{}_sla.bin", std::process::id()));
        std::fs::write(&da_path, &da_bytes).unwrap();

        // SEND_DA 阶段设备回 0x1D0D（SLA required）→ boot_da 必须失败且**不假成功**，
        // Bose BROM 会话随之销毁（失败后不允许复用）。
        let mut script_brom: Vec<u8> = Vec::new();
        script_brom.push(0xD8);
        // cfg = 0x00000002（SLA 置位，大端）；status = 0
        script_brom.extend_from_slice(&[0x00, 0x00, 0x00, 0x02, 0x00, 0x00]);
        script_brom.push(0xD7);
        script_brom.extend_from_slice(&0x4000_1000u32.to_be_bytes());
        script_brom.extend_from_slice(&(da1.len() as u32).to_be_bytes());
        script_brom.extend_from_slice(&8u32.to_be_bytes());
        script_brom.extend_from_slice(&[0x1D, 0x0D]); // status = SLA_REQUIRED

        let mock_brom = MockTransport::with_rx(&script_brom);
        let brom = BromSession::new(shared_transport(mock_brom));
        let mut session = MtkDeviceSession::from_brom_session_for_tests(brom, 0x6781);

        let err = session.boot_da(&da_path, None).unwrap_err();
        assert_eq!(err.kind, kun_core::ErrorKind::Unsupported);
        assert!(err.message.contains("SLA"));
        assert!(session.brom().is_none(), "失败后 BROM 会话必须被销毁");
        assert!(session.xflash().is_none());

        std::fs::remove_file(&da_path).ok();
    }
}
