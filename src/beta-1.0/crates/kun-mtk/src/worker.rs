//! `worker` — MTK 会话的刷写编排（对应 C++ 的 `MtkWorker.h/.cpp`）。
//!
//! C++ 版用专用 QThread + queued slot 持有已引导的会话（QSerialPort 线程亲和性逼出的
//! 唯一正解）。Rust 版不内建线程：所有方法都是**同步阻塞**的，由调用方决定在哪个线程
//! 跑（通常是一个 worker 线程 + 自己的消息队列，或 GUI 的后台任务）。
//! 取消信号是共享的 [`Arc<AtomicBool>`]：`request_cancel()` 直接设置，长循环里轮询。
//!
//! UI 事件经回调向外透传（全部可选）：log / progress / row_status / gpt_read。

use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use kun_core::{Error, Result};

use crate::device;
use crate::device_session::MtkDeviceSession;
use crate::types::{
    DaTarget, LogFn, ProgressFn, StorageType, lun_to_target, region_to_target,
};
use crate::xml_da::XmlDa;
use crate::xflash::resolve_read_storage;

/// 端口锁定：打开 BROM 口失败（设备跳到新口去了 / 还在重新枚举）时，
/// 扫描跟口的轮数与间隔（12 × 250ms ≈ 3 秒，够 Windows 重新绑定一次 usbser）。
const PORT_RELOCK_ROUNDS: usize = 12;
const PORT_RELOCK_INTERVAL_MS: u64 = 250;

/// 一个刷写 / 读回作业（一个分区）。
#[derive(Debug, Clone)]
pub struct MtkJob {
    /// 表格行号（回填状态用；-1 = 无 UI 上下文）。
    pub row: i32,
    /// 分区名。
    pub name: String,
    /// 写：源镜像；读：目标文件（由页面算好）。
    pub file_path: String,
    /// 存储偏移（scatter 的 physical_start_addr）。
    pub addr: u64,
    /// 写：分区容量（须容纳 512 补齐）；读/擦除：操作字节数。
    pub size: u64,
    /// EMMC_USER / EMMC_BOOT_1 / UFS_LU0 …
    pub region: String,
    pub storage: StorageType,
}

impl Default for MtkJob {
    fn default() -> Self {
        Self {
            row: -1,
            name: String::new(),
            file_path: String::new(),
            addr: 0,
            size: 0,
            region: String::new(),
            storage: StorageType::None,
        }
    }
}

/// `validate_jobs` 的失败载体（message + 出问题的行）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobValidationError {
    pub message: String,
    /// 出问题的作业行号；-1 = 作业列表级错误（如空列表）。
    pub row: i32,
}

/// 擦除/写入/读回作业的统一编排器。一个实例在一个线程里顺序处理作业。
pub struct MtkWorker {
    session: Option<MtkDeviceSession>,
    com_port: String,
    da_path: String,
    preloader_path: String,
    da_ready: bool,
    experimental_xml_da: bool,
    cancel: Arc<AtomicBool>,
    log_fn: Option<LogFn>,
    progress_fn: Option<ProgressFn>,
    row_status_fn: Option<Box<dyn Fn(i32, &str)>>,
    gpt_read_fn: Option<Box<dyn Fn(bool, u32, u32, &[u8], &str)>>,
    /// BROM 串口波特率（`None` = 库默认 115200）。
    ///
    /// 对应 C++「设置 › 刷机引擎 › 串口波特率（MTK 引导）」：老平台在 921600 下
    /// 握手会丢字节，需要降到 115200/460800。以前 Rust 版这个下拉框是纯 UI 状态，
    /// 一个字节都没传到串口。
    baud_rate: Option<u32>,
    /// 传输包间隔（毫秒）。兼容模式 = 3ms，正常 = 0。
    packet_delay_ms: u64,
    /// 最近一次 [`read_gpt`](Self::read_gpt) 实际解析出的存储类型。
    /// 调用方（CLI / UI）据此把分区地址映射到 EMMC_USER / UFS_LU0 这类 region 串。
    last_read_storage: Option<StorageType>,
}

impl Default for MtkWorker {
    fn default() -> Self {
        Self::new()
    }
}

impl MtkWorker {
    pub fn new() -> Self {
        Self {
            session: None,
            com_port: String::new(),
            da_path: String::new(),
            preloader_path: String::new(),
            da_ready: false,
            experimental_xml_da: false,
            cancel: Arc::new(AtomicBool::new(false)),
            log_fn: None,
            progress_fn: None,
            row_status_fn: None,
            gpt_read_fn: None,
            baud_rate: None,
            packet_delay_ms: 0,
            last_read_storage: None,
        }
    }

    /// 最近一次 [`read_gpt`](Self::read_gpt) 实际使用的存储类型（`None` = 尚未成功读过）。
    pub fn last_read_storage(&self) -> Option<StorageType> {
        self.last_read_storage
    }

    /// 当前锁定的端口（COM 口或 USB 选择器）。
    ///
    /// 端口锁定口径：设备在 BROM → Preloader → DA 之间跳口（COM 口号变化）时，
    /// 这里会同步成设备当前所在的新口；打开端口失败但设备跳到新口时也会自动跟过去。
    pub fn locked_port(&self) -> &str {
        &self.com_port
    }

    /// 设置 BROM 串口波特率（`None` = 库默认 115200）。
    pub fn set_baud_rate(&mut self, baud: Option<u32>) {
        self.baud_rate = baud;
    }

    /// 设置传输包间隔（兼容模式）。0 = 全速。
    pub fn set_packet_delay_ms(&mut self, delay_ms: u64) {
        self.packet_delay_ms = delay_ms;
    }

    /// 线程安全：UI 线程直接调，worker 在长循环里轮询。
    pub fn request_cancel(&self) {
        self.cancel.store(true, Ordering::Release);
    }

    fn reset_cancel(&self) {
        self.cancel.store(false, Ordering::Release);
    }

    pub fn cancel_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancel)
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    /// 设置日志回调：(level, message)。
    pub fn set_log_fn(&mut self, log: LogFn) {
        self.log_fn = Some(log);
    }

    /// 进度回调：(已完成字节, 总字节)。
    pub fn set_progress_fn(&mut self, progress: ProgressFn) {
        self.progress_fn = Some(progress);
    }

    /// 表格行状态回调（row, 状态文本），如 "写入中…" / "完成" / "失败"。
    pub fn set_row_status_fn(&mut self, f: Box<dyn Fn(i32, &str)>) {
        self.row_status_fn = Some(f);
    }

    /// GPT 读回结果回调（与 C++ 的 gptRead 信号同口径）：
    /// (ok, lun, sector_size, data, message)。
    pub fn set_gpt_read_fn(&mut self, f: Box<dyn Fn(bool, u32, u32, &[u8], &str)>) {
        self.gpt_read_fn = Some(f);
    }

    /// 实验开关：走 XML（文本）DA 而不是 XFlash（二进制 DA）引导。
    /// 整条 XML DA 路径没有真机验证过，默认关闭；失败后设备必须重新拔插回 BROM。
    pub fn set_experimental_xml_da(&mut self, enabled: bool) {
        if self.experimental_xml_da == enabled {
            return;
        }
        self.experimental_xml_da = enabled;
        self.log(
            "warning",
            if enabled {
                "已启用 XML DA（实验性，未真机验证）：引导失败后设备需重新拔插回 BROM"
            } else {
                "已关闭 XML DA，恢复 XFlash（二进制 DA）路径"
            },
        );
    }

    fn log(&self, level: &str, message: impl AsRef<str>) {
        if let Some(log) = &self.log_fn {
            log(level, message.as_ref());
        }
    }

    fn row_status(&self, row: i32, text: &str) {
        if row >= 0 {
            if let Some(row_fn) = &self.row_status_fn {
                row_fn(row, text);
            }
        }
    }

    /// 释放会话。必须与后续使用发生在同一线程。
    pub fn close_session(&mut self) {
        self.session = None;
        self.da_ready = false;
        self.reset_cancel();
    }

    /// 失败/取消后释放会话：**不**复用旧 RAW 通道；m_com_port 保留用于重新发现。
    fn release_failed_session(&mut self) {
        if self.session.take().is_some() {
            self.log(
                "warning",
                "MTK 会话已释放，禁止复用失败/取消后的 RAW 通道；请重新连接设备",
            );
        }
        self.da_ready = false;
    }

    /// DA 干净拒绝（会话仍 `is_usable()`）时保留会话，只有帧边界真的坏了才释放：
    /// 否则「存储类型选错」这类可恢复错误也会强迫用户重新拔插引导 DA（几分钟）。
    fn release_if_unusable(&mut self) {
        let usable = self.session.as_ref().is_some_and(|session| {
            match session.xflash() {
                Some(xflash) => xflash.is_usable(),
                None => session.xml().is_some_and(|xml| xml.is_usable()),
            }
        });
        if !usable {
            self.release_failed_session();
        }
    }

    /// 同 [`release_failed_session`]，但带上**具体失败原因**，避免用户误读成握手失败。
    fn release_failed_session_with_reason(&mut self, reason: &str) {
        if self.session.take().is_some() {
            self.log(
                "warning",
                &format!("MTK 会话已释放：{reason}；RAW 通道不可复用，请重新连接设备"),
            );
        }
        self.da_ready = false;
    }

    /// 引导 DA（XFlash 二进制 DA 或 XML 文本 DA，按实验开关分流）。
    /// 自由函数 [`boot_da_session`]：调用方自行拆借 self 的字段（da_path 等），
    /// 避免与 session 的 `&mut` 借用冲突。
    fn boot_da_ready(&self, session: &mut MtkDeviceSession) -> Result<()> {
        // `MTK_DA_v6` 是 XML/DA2 体系（mtkclient 在 setup() 里直接把 v6 loader 的
        // damode 设为 XML）。以前这里只看用户手动的实验开关，v6 DA 被强行走
        // XFlash 二进制握手，Dimensity 1200 等新平台在「DA 已上传但 stage2 不亮」
        // 处失败。现在 v6 自动走文本 DA 路径。
        let xml_v6 = da_file_prefers_xml(&self.da_path);
        let use_xml = self.experimental_xml_da || xml_v6;
        if self.experimental_xml_da {
            self.log(
                "warning",
                "XML DA（实验性，未真机验证）引导中 —— 失败后设备必须重新拔插回 BROM",
            );
        } else if xml_v6 {
            self.log(
                "info",
                "检测到 MTK_DA_v6：自动使用 XML DA 路径（新平台 / Dimensity 1200 兼容）",
            );
        }
        // 借用顺序：先取配置（&self 共享借用，只读），session 由调用方借出。
        boot_da_session(session, &self.da_path, &self.preloader_path, use_xml)
    }

    /// 打开 BROM 口 → 握手 → 读 HW code → 引导 DA（da_path 为空则只连不引导）。
    ///
    /// 端口锁定：打开失败时自动扫描并跟到同一台 MTK 设备跳过去的新口（见
    /// [`Self::open_brom_locked`]）；DA 引导完成后再把 `com_port` 同步成 DA 口。
    pub fn open_and_boot(
        &mut self,
        com_port: &str,
        da_path: &str,
        preloader_path: &str,
    ) -> Result<u16> {
        self.reset_cancel();
        self.com_port = com_port.to_string();
        if !da_path.is_empty() {
            self.da_path = da_path.to_string();
        }
        self.preloader_path = preloader_path.to_string();
        self.session = None;
        self.da_ready = false;

        let (mut session, locked_selector) = self.open_brom_locked(com_port)?;
        self.com_port = locked_selector.clone();
        if self.packet_delay_ms > 0 {
            session.set_packet_delay_ms(self.packet_delay_ms);
        }
        // 日志/进度回调交给 session（open 阶段产生的行已缓冲在 session 里）。
        // 用 clone 而不是 take：worker 自己还要用同一份回调写「握手成功」/失败日志。
        if let Some(log) = self.log_fn.clone() {
            session.set_log_fn(log);
        }
        if let Some(progress) = self.progress_fn.clone() {
            session.set_progress_fn(progress);
        }
        let hw_code = session.hw_code();
        self.log(
            "success",
            format!("BROM 握手成功：{locked_selector}（HW code 0x{hw_code:04X}）"),
        );

        if self.da_path.is_empty() {
            self.log("info", "尚未指定 DA 文件，无法刷写分区");
            self.session = Some(session);
            return Ok(hw_code);
        }
        let result = self.boot_da_ready(&mut session);
        match result {
            Ok(()) => {
                self.da_ready = true;
                let after = session.com_port().to_string();
                self.sync_locked_port_from(&after);
                self.session = Some(session);
                Ok(hw_code)
            }
            Err(e) => {
                if self.cancelled() {
                    self.session = Some(session);
                    return Err(Error::cancelled());
                }
                // 🔴 不要在「握手成功」之后紧接着说「会话已释放」——
                //    用户看到的是「✓ 握手成功」下一行「! 会话已释放」，会以为握手失败。
                //    实际是握手成功、**DA 引导**失败。这里把原因说清楚。
                self.session = Some(session);
                self.release_failed_session_with_reason(&format!(
                    "DA 引导失败（BROM 握手是成功的）：{}",
                    e.message
                ));
                Err(e)
            }
        }
    }

    /// 端口锁定：把 worker 记住的口同步成会话当前所在的真实口（DA 引导后口号可能变了）。
    fn sync_locked_port_from(&mut self, session_port: &str) {
        let current = session_port.trim();
        if current.is_empty() || current.eq_ignore_ascii_case(&self.com_port) {
            return;
        }
        self.log(
            "info",
            format!(
                "端口锁定：设备口已变为 {current}（原 {}），已锁定到该口",
                self.com_port
            ),
        );
        self.com_port = current.to_string();
    }

    /// 按「端口锁定」口径打开 BROM 口。
    ///
    /// 先用请求的端口；打不开（旧 COM 口号随跳口消失 / 设备还在重新枚举）时扫描
    /// 当前 MTK 设备，按 [`device::relock_mtk_port`] 把锁跟到同一台设备的新端口再打开。
    /// MTK 设备在 BROM → Preloader → DA 之间跳口是常态（天玑 1200 及以下尤其明显），
    /// 不能对着旧口号直接判死。
    fn open_brom_locked(&self, requested: &str) -> Result<(MtkDeviceSession, String)> {
        let cancel = Arc::clone(&self.cancel);
        let err = match MtkDeviceSession::open_brom_with_baud(
            requested,
            Some(Arc::clone(&cancel)),
            true,
            self.baud_rate,
        ) {
            Ok(session) => return Ok((session, requested.to_string())),
            Err(err) => err,
        };
        if self.cancelled() {
            return Err(err);
        }
        for round in 0..PORT_RELOCK_ROUNDS {
            if round > 0 {
                std::thread::sleep(std::time::Duration::from_millis(PORT_RELOCK_INTERVAL_MS));
            }
            if self.cancelled() {
                break;
            }
            let devices = device::scan_mtk_devices();
            match device::relock_mtk_port(requested, &devices) {
                // 旧口还枚举得到却打不开：被别的程序占用 / 驱动异常，原地重试没意义。
                device::PortLock::Same(_) => break,
                // 设备还没重新枚举出来，等下一轮。
                device::PortLock::Missing => continue,
                device::PortLock::Jumped { to, .. } | device::PortLock::New(to) => {
                    let selector = to.port_selector();
                    if selector.is_empty() || selector.eq_ignore_ascii_case(requested) {
                        continue;
                    }
                    if to.stage == crate::types::DeviceStage::Da {
                        return Err(Error::transport(format!(
                            "端口锁定：设备当前的口是 {selector}（DA 阶段，PID 0x{:04X}），不是 BROM 口 —— 已经引导过 DA 的设备接不上 BROM 握手，请断电重插回 BROM 后再试",
                            to.pid
                        )));
                    }
                    self.log(
                        "warning",
                        format!(
                            "端口锁定：{requested} 打不开，同一台 MTK 设备跳到了 {selector}（{} 阶段，PID 0x{:04X}），自动跟到新端口",
                            to.stage.name(),
                            to.pid
                        ),
                    );
                    match MtkDeviceSession::open_brom_with_baud(
                        &selector,
                        Some(Arc::clone(&cancel)),
                        true,
                        self.baud_rate,
                    ) {
                        Ok(session) => {
                            self.log(
                                "success",
                                format!("端口已锁定：{selector}（{} 阶段）", to.stage.name()),
                            );
                            return Ok((session, selector));
                        }
                        Err(e) => {
                            self.log(
                                "info",
                                format!(
                                    "跟到 {selector} 后仍没握上手（{}），继续等设备重新枚举…",
                                    e.message
                                ),
                            );
                        }
                    }
                }
            }
        }
        Err(err)
    }

    /// 引导 DA（若尚未引导）—— 供「连接」与「下载」之间的显式步骤。
    pub fn boot_da(&mut self, da_path: &str, preloader_path: &str) -> Result<()> {
        self.reset_cancel();
        if !da_path.is_empty() {
            self.da_path = da_path.to_string();
        }
        self.preloader_path = preloader_path.to_string();
        self.ensure_ready().map(|()| {
            self.da_ready = true;
        })
    }

    /// 确保会话 + DA 已就绪（否则按已记住的路径引导一次）。
    fn ensure_ready(&mut self) -> Result<()> {
        if self.cancelled() {
            self.release_failed_session();
            return Err(Error::cancelled());
        }
        if let Some(session) = self.session.as_ref() {
            if let Some(xflash) = session.xflash() {
                if !xflash.is_usable() {
                    self.release_failed_session();
                }
            }
        }
        if self.session.is_none() {
            if self.com_port.is_empty() {
                return Err(Error::invalid_input("尚未连接设备"));
            }
            // 🔴 重新发现端口，不要直接复用 m_com_port。
            //    走到这里意味着会话刚刚被释放（DA 引导失败 / 取消 / DA 通道失效），
            //    此刻 com_port 是**上一次连接时**看到的那个口号 —— 它对现在毫无保证：
            //      · 失败后设备可能已跳进 DA（PID 0x2001），旧口号留在 DA 口上 →
            //        对 DA 口做 BROM 握手，必失败；
            //      · 设备掉线后重新枚举，常常分配**不同**口号 → 旧口号打不开；
            //      · 设备掉回 BROM 且口号不变 → 这正是能自动恢复的那一类。
            match device::find_mtk_device(crate::types::DeviceStage::Disconnected) {
                Some(fresh) => {
                    let selector = fresh.port_selector();
                    if selector.is_empty() {
                        return Err(Error::transport(format!(
                            "已看到 MTK 设备（{}，PID 0x{:04X}）但取不到 COM 口或 USB 选择器：请安装 MTK VCOM 驱动（设备管理器里不应有感叹号）",
                            fresh.stage.name(),
                            fresh.pid
                        )));
                    }
                    if !selector.eq_ignore_ascii_case(&self.com_port) {
                        self.log(
                            "info",
                            format!(
                                "重新发现设备：{}（PID 0x{:04X}）→ {}（上次是 {}），按新通道重连",
                                fresh.stage.name(),
                                fresh.pid,
                                selector,
                                self.com_port
                            ),
                        );
                        self.com_port = selector;
                    }
                }
                None => {
                    // 没有 BROM 侧设备。若设备正卡在 DA（0x2001），BROM 握手接不上它，而
                    // 本函数能做的所有事都必须经 BROM —— 这条路只能靠物理断电重插。明确
                    // 说出来，别让用户对着"打开 COMx 失败"猜。
                    if device::find_mtk_device(crate::types::DeviceStage::Da).is_some() {
                        return Err(Error::transport(
                            "设备当前停在 DA 模式，无法直接回到 BROM 握手：请把设备断电重插（关机后按住音量键插入）进入 BROM 后重试",
                        ));
                    }
                    // 连 DA 都没有：扫描不到任何设备。沿用旧口号兜底试一次。
                }
            }
            let (mut session, locked_selector) = self.open_brom_locked(&self.com_port)?;
            self.com_port = locked_selector.clone();
            if self.packet_delay_ms > 0 {
                session.set_packet_delay_ms(self.packet_delay_ms);
            }
            if let Some(log) = self.log_fn.clone() {
                session.set_log_fn(log);
            }
            if let Some(progress) = self.progress_fn.clone() {
                session.set_progress_fn(progress);
            }
            let hw_code = session.hw_code();
            self.log(
                "success",
                format!("已自动重连 BROM：{locked_selector}（HW code 0x{hw_code:04X}）"),
            );
            self.session = Some(session);
        }
        if !self.session.as_ref().is_some_and(MtkDeviceSession::da_ready) {
            if self.da_path.is_empty() {
                return Err(Error::invalid_input("刷写分区需要 DA 高速通道，请先选择 DA 文件"));
            }
            if self.experimental_xml_da {
                self.log(
                    "warning",
                    "XML DA（实验性，未真机验证）引导中 —— 失败后设备必须重新拔插回 BROM",
                );
            }
            let da_path = self.da_path.clone();
            let preloader_path = self.preloader_path.clone();
            let xml_v6 = da_file_prefers_xml(&da_path);
            let use_xml = self.experimental_xml_da || xml_v6;
            if use_xml && !self.experimental_xml_da && xml_v6 {
                self.log(
                    "info",
                    "检测到 MTK_DA_v6：自动使用 XML DA 路径",
                );
            }
            let was_cancelled = self.cancelled();
            let session = self.session.as_mut().expect("session 存在");
            if let Err(e) = boot_da_session(session, &da_path, &preloader_path, use_xml) {
                let err = if was_cancelled { Error::cancelled() } else { e };
                self.release_failed_session();
                return Err(err);
            }
            // 端口锁定：DA 重新枚举后口号可能已变（BROM COM5 → DA COM7），同步 worker 记住的口。
            let port_after = session.com_port().to_string();
            self.sync_locked_port_from(&port_after);
        }
        self.da_ready = true;
        Ok(())
    }

    fn validate_jobs(&self, jobs: &[MtkJob]) -> std::result::Result<Vec<DaTarget>, JobValidationError> {
        validate_jobs(jobs)
    }

    /// 写入一批分区（顺序执行；任何一步失败都终止整批并释放会话）。
    /// 成功返回写入完成的分区数。
    pub fn write_jobs(&mut self, jobs: &[MtkJob]) -> Result<usize> {
        self.reset_cancel();
        let targets = self.validate_jobs(jobs).map_err(|e| {
            self.row_status(e.row, "失败");
            self.log("error", &e.message);
            Error::invalid_input(e.message)
        })?;

        // 整批镜像在任何 WRITE_DATA 之前检查并保持打开，避免后续路径被替换。
        struct Source {
            bytes_len: u64,
            path: PathBuf,
        }
        let mut sources = Vec::with_capacity(jobs.len());
        for job in jobs {
            if self.cancelled() {
                self.release_failed_session();
                return Err(Error::cancelled());
            }
            let path = Path::new(&job.file_path);
            if job.file_path.is_empty() {
                return Err(self.job_fail(&format!("{}：镜像路径为空", job.name), job.row));
            }
            let meta = std::fs::metadata(path).map_err(|e| {
                self.job_fail(&format!("{}：无法读取镜像 {}（{e}）", job.name, job.file_path), job.row)
            })?;
            let length = meta.len();
            if length == 0 {
                return Err(self.job_fail(&format!("{}：镜像为空", job.name), job.row));
            }
            let padded = length.saturating_add(511) & !511;
            if padded > job.size || padded > u64::MAX - job.addr {
                return Err(self.job_fail(
                    &format!(
                        "{}：镜像含 512 补齐后为 {padded} 字节，超过分区容量 {}",
                        job.name, job.size
                    ),
                    job.row,
                ));
            }
            // sparse 镜像检测：拒绝把容器直接写进分区
            let mut header = [0u8; 4];
            if read_file_header(path, &mut header).is_some() && is_sparse_magic(&header) {
                return Err(self.job_fail(
                    &format!(
                        "{}：不支持 Android sparse 镜像，请先解码为 raw；不可将 sparse 容器直接写入",
                        job.name
                    ),
                    job.row,
                ));
            }
            sources.push(Source { bytes_len: length, path: path.to_path_buf() });
        }

        self.ensure_ready()?;

        let mut done = 0usize;
        for (index, job) in jobs.iter().enumerate() {
            if self.cancelled() {
                self.release_failed_session();
                return Err(Error::cancelled());
            }
            let source = &sources[index];
            let target = &targets[index];
            let mut file = std::fs::File::open(&source.path).map_err(|e| {
                self.job_fail(&format!("{}：镜像在预检后无法重新打开（{e}）", job.name), job.row)
            })?;
            use std::io::{Read as _, Seek as _};
            let meta_len = file.metadata().map(|m| m.len()).unwrap_or(0);
            if meta_len != source.bytes_len {
                return Err(
                    self.job_fail(&format!("{}：镜像在预检后发生变化或无法定位", job.name), job.row)
                );
            }
            // 预检后再验一次 sparse 头（镜像可能被替换）
            let mut head = [0u8; 4];
            if file.read_exact(&mut head).is_ok() && is_sparse_magic(&head) {
                return Err(self.job_fail(
                    &format!("{}：镜像在预检后变成 sparse 格式，已中止", job.name),
                    job.row,
                ));
            }
            if file.seek(std::io::SeekFrom::Start(0)).is_err() {
                return Err(
                    self.job_fail(&format!("{}：镜像在预检后无法定位到开头", job.name), job.row)
                );
            }
            self.row_status(job.row, "写入中…");
            self.log(
                "info",
                format!(
                    "[{}] 开始写入：0x{:x}，{} 字节 → {}（parttype={}）",
                    job.name, job.addr, source.bytes_len, target.label, target.part_type
                ),
            );
            let result = {
                let session = self.session.as_mut().expect("ensure_ready 后会话存在");
                if let Some(xflash) = session.xflash_mut() {
                    // 流式读镜像 + 内部流式 512 补零；不把大镜像整个装进内存
                    xflash.write_from_device(
                        job.addr,
                        source.bytes_len,
                        target.storage,
                        target.part_type,
                        &mut file,
                    )
                } else if let Some(xml) = session.xml_mut() {
                    // MTK_DA_v6 / XML DA：按存储名 + 偏移写，同样补零到 512。
                    let padded = source.bytes_len.saturating_add(511) & !511;
                    let mut reader = ZeroPaddingReader::new(
                        &mut file,
                        source.bytes_len,
                        padded.saturating_sub(source.bytes_len),
                    );
                    XmlDa::new(xml)
                        .write_flash(&xml_storage_name(target), job.addr, padded, &mut reader)
                        .map(|_| ())
                } else {
                    Err(Error::protocol("DA 会话不存在（既没有 XFlash 也没有 XML 通道）"))
                }
            };
            match result {
                Ok(()) => {}
                Err(e) => {
                    let final_err = if self.cancelled() { Error::cancelled() } else { e };
                    self.release_if_unusable();
                    return Err(self.job_fail(&format!("{}：{}", job.name, final_err.message), job.row));
                }
            }
            done += 1;
            self.row_status(job.row, "完成");
            self.log(
                "success",
                format!("[{}] 写入完成（{} 字节，末扇区补零）", job.name, source.bytes_len),
            );
        }
        self.log("success", format!("下载完成：{done} 个分区"));
        Ok(done)
    }

    /// 读回一批分区（原子保存：先写临时文件再 rename）。成功返回读回完成的分区数。
    pub fn read_jobs(&mut self, jobs: &[MtkJob]) -> Result<usize> {
        self.reset_cancel();
        let targets = self.validate_jobs(jobs).map_err(|e| {
            self.row_status(e.row, "失败");
            self.log("error", &e.message);
            Error::invalid_input(e.message)
        })?;
        for job in jobs {
            if job.file_path.is_empty() {
                return Err(self.job_fail(&format!("{}：读回目标路径为空", job.name), job.row));
            }
        }
        self.ensure_ready()?;

        let mut done = 0usize;
        for (index, job) in jobs.iter().enumerate() {
            if self.cancelled() {
                self.release_failed_session();
                return Err(Error::cancelled());
            }
            let target = &targets[index];
            let tmp_path = read_tmp_path(&job.file_path);
            self.row_status(job.row, "读取中…");
            self.log(
                "info",
                format!(
                    "[{}] 开始读回：0x{:x}，{} 字节 ← {}",
                    job.name, job.addr, job.size, target.label
                ),
            );
            let read_result = (|| {
                let session = self.session.as_mut().expect("ensure_ready 后会话存在");
                let mut file = std::fs::File::create(&tmp_path).map_err(|e| {
                    Error::io(format!("{}：无法创建临时文件 {}：{e}", job.name, tmp_path.display()))
                })?;
                let result = if let Some(xflash) = session.xflash_mut() {
                    xflash_stream_to_device(job, target, xflash, &mut file)
                } else if let Some(xml) = session.xml_mut() {
                    XmlDa::new(xml)
                        .read_flash(&xml_storage_name(target), job.addr, job.size, &mut file)
                        .map(|_| ())
                } else {
                    Err(Error::protocol("DA 会话不存在（既没有 XFlash 也没有 XML 通道）"))
                };
                match result {
                    Ok(()) => {
                        file.sync_all().map_err(|e| Error::io(format!("{}：临时文件落盘失败：{e}", job.name)))?;
                        drop(file);
                        atomic_commit(&tmp_path, Path::new(&job.file_path)).map_err(|e| {
                            Error::io(format!("{}：读回文件提交失败：{}", job.name, e.message))
                        })?;
                        Ok(())
                    }
                    Err(e) => {
                        drop(file);
                        let _ = std::fs::remove_file(&tmp_path);
                        Err(e)
                    }
                }
            })();
            match read_result {
                Ok(()) => {}
                Err(e) => {
                    let final_err = if self.cancelled() { Error::cancelled() } else { e };
                    self.release_if_unusable();
                    return Err(self.job_fail(&format!("{}：{}", job.name, final_err.message), job.row));
                }
            }
            done += 1;
            self.row_status(job.row, "已读回");
            self.log(
                "success",
                format!("[{}] 读回 {} 字节 → {}", job.name, job.size, job.file_path),
            );
        }
        self.log("success", format!("读回完成：{done} 个分区"));
        Ok(done)
    }

    /// 擦除（DA FORMAT）。整分区擦除时 addr/size 取 scatter 里的起始地址与大小；
    /// 与写入一样走 DA 高速通道，**不可回滚** —— 调用方必须先让用户确认。
    pub fn format_jobs(&mut self, jobs: &[MtkJob]) -> Result<usize> {
        self.reset_cancel();
        let targets = self.validate_jobs(jobs).map_err(|e| {
            self.row_status(e.row, "失败");
            self.log("error", &e.message);
            Error::invalid_input(e.message)
        })?;
        self.ensure_ready()?;

        let mut done = 0usize;
        for (index, job) in jobs.iter().enumerate() {
            if self.cancelled() {
                self.release_failed_session();
                return Err(Error::cancelled());
            }
            let target = &targets[index];
            self.row_status(job.row, "擦除中…");
            self.log(
                "warning",
                format!(
                    "[{}] 开始擦除：0x{:x}，{} → {}（parttype={}）",
                    job.name,
                    job.addr,
                    human_bytes(job.size),
                    target.label,
                    target.part_type
                ),
            );
            let result = {
                let session = self.session.as_mut().expect("ensure_ready 后会话存在");
                if let Some(xflash) = session.xflash_mut() {
                    xflash.format(job.addr, job.size, target.storage, target.part_type)
                } else if let Some(xml) = session.xml_mut() {
                    // XML DA 侧没有 XFlash FORMAT 命令：用 WRITE-FLASH 覆盖全零达到
                    // 清除效果。仍走完整预检 + 二次确认，不会比 XFlash 路径更宽松。
                    let mut zeros = ZeroReader { remaining: job.size };
                    XmlDa::new(xml)
                        .write_flash(&xml_storage_name(target), job.addr, job.size, &mut zeros)
                        .map(|_| ())
                } else {
                    Err(Error::protocol("DA 会话不存在（既没有 XFlash 也没有 XML 通道）"))
                }
            };
            match result {
                Ok(()) => {}
                Err(e) => {
                    let final_err = if self.cancelled() { Error::cancelled() } else { e };
                    self.release_if_unusable();
                    return Err(self.job_fail(&format!("{}：{}", job.name, final_err.message), job.row));
                }
            }
            done += 1;
            self.row_status(job.row, "已擦除");
            self.log(
                "success",
                format!("[{}] 擦除完成（{}）", job.name, human_bytes(job.size)),
            );
        }
        self.log("success", format!("擦除完成：{done} 个分区"));
        Ok(done)
    }

    /// 读设备分区表：从 LBA0 起读 1 MiB，交给 UI 解析 GPT。
    /// storage_type 是 `StaticStorageType as u32`：
    ///   · 0（None）= 未知 → resolve_read_storage()：先 probe_storage_type() 被动探测，
    ///     探测不出再 detect_storage_by_read() 试读反证（先 UFS LBA0、被拒换 eMMC），
    ///     都失败才明确报错要求用户手选 —— 绝不静默猜 eMMC；
    ///   · 其余值权威 —— 来自 UI 的「存储」下拉框，探测都不会覆盖它。
    /// 成功返回 (lun, sector_size, 数据)。无论成败，恰好调用一次 gpt_read 回调。
    #[allow(clippy::too_many_arguments)]
    pub fn read_gpt(
        &mut self,
        lun: u32,
        sector_size: u32,
        storage_type: u32,
    ) -> Result<(u32, u32, Vec<u8>)> {
        self.reset_cancel();
        const GPT_READ_BYTES: u64 = 1024 * 1024;

        let finish = |worker: &Self, ok: bool, data: &[u8], message: &str| {
            if let Some(gpt_read) = &worker.gpt_read_fn {
                gpt_read(ok, lun, sector_size, data, message);
            }
        };

        let outcome = (|| {
            self.ensure_ready()?;
            let requested = match storage_type {
                1 => StorageType::Nor,
                2 => StorageType::Nand,
                3 => StorageType::Emmc,
                4 => StorageType::Sdmmc,
                5 => StorageType::Ufs,
                _ => StorageType::None,
            };
            let session = self.session.as_mut().expect("ensure_ready 后会话存在");
            if let Some(xflash) = session.xflash_mut() {
                // storageType 是 UI 的「存储」下拉框：0 = 未知 → 判断；其余值权威。
                // 🔴 这里**绝不猜测**存储类型。
                let storage = resolve_read_storage(Some(xflash), requested)?;
                let target = lun_to_target(storage, lun)
                    .ok_or_else(|| Error::invalid_input("LUN 越界或不支持的存储类型"))?;
                let label = target.label.clone();
                let data = xflash.read_data(0, GPT_READ_BYTES, target.storage, target.part_type)?;
                Ok::<(String, Vec<u8>, StorageType), Error>((label, data, storage))
            } else if let Some(xml) = session.xml_mut() {
                // MTK_DA_v6（XML DA）没有 XFlash 的 storage probe，按用户选项或
                // UFS → eMMC 顺序直接用 READ-FLASH 读 LBA0，校验读到的确是 GPT。
                // Dimensity 1200 (MT6893) 等新平台通常走 UFS-LU0。
                let candidates: Vec<StorageType> = match requested {
                    StorageType::None => vec![StorageType::Ufs, StorageType::Emmc],
                    other => vec![other],
                };
                let mut last_error: Option<Error> = None;
                for storage in candidates {
                    let Some(label) = XmlDa::storage_name_for_lun(storage, lun) else {
                        last_error = Some(Error::invalid_input(format!(
                            "XML DA 不支持 {} 的 LUN {lun}",
                            storage.name()
                        )));
                        continue;
                    };
                    let mut data = Vec::with_capacity(GPT_READ_BYTES as usize);
                    match XmlDa::new(xml).read_flash(&label, 0, GPT_READ_BYTES, &mut data) {
                        Ok(_) if crate::storage::parse_gpt(&data).is_ok() => {
                            return Ok((label, data, storage));
                        }
                        Ok(n) => {
                            last_error = Some(Error::protocol(format!(
                                "{label} 读回 {n} 字节，但内容不是有效的 GPT 分区表"
                            )));
                        }
                        Err(e) => {
                            last_error = Some(Error::new(
                                e.kind,
                                format!("{label} 读取失败：{}", e.message),
                            ));
                        }
                    }
                }
                Err(last_error.unwrap_or_else(|| {
                    Error::protocol("XML DA 读分区表失败：没有任何可用的存储通道")
                }))
            } else {
                Err(Error::protocol("DA 会话不存在（既没有 XFlash 也没有 XML 通道）"))
            }
        })();

        match outcome {
            Ok((label, data, storage)) => {
                self.last_read_storage = Some(storage);
                self.log(
                    "success",
                    format!("{label}：已读取分区表 {} 字节（LUN {lun}）", human_bytes(data.len() as u64)),
                );
                finish(self, true, &data, "");
                Ok((lun, sector_size, data))
            }
            Err(e) => {
                // 读失败分两种，对用户的意义完全不同：
                //   ① 命令级拒绝（LUN 不对 / 该分区没有 GPT / 存储类型选错）→ 会话**仍然可用**；
                //   ② 帧边界已不可信 → 必须重新引导 DA。
                let session_still_usable = self
                    .session
                    .as_ref()
                    .is_some_and(|session| {
                        session
                            .xflash()
                            .is_some_and(crate::xflash::XflashSession::is_usable)
                            || session
                                .xml()
                                .is_some_and(crate::xml_session::XmlSession::is_usable)
                    });
                let message = if session_still_usable {
                    format!(
                        "{} —— DA 会话仍可用，可换 LUN 或存储类型后直接重试，无需重新连接",
                        e.message
                    )
                } else {
                    self.release_failed_session();
                    format!("{} —— DA 会话已失效，请重新连接并引导 DA", e.message)
                };
                finish(self, false, &[], &message);
                Err(Error::new(e.kind, message))
            }
        }
    }

    /// DA SHUTDOWN：让设备重启回系统（不经过 BROM 复位）。
    pub fn shutdown_device(&mut self) -> Result<()> {
        self.reset_cancel();
        // xflash() 在 DA 引导失败/会话刚释放时可能为空 —— 与 da_ready 一起双重把门。
        if self.session.is_none() || !self.da_ready {
            return Err(Error::invalid_input("尚未连接设备，无法发送重启命令"));
        }
        let session = self.session.as_mut().expect("session 存在");
        if let Some(xflash) = session.xflash_mut() {
            xflash.shutdown()?;
        } else if let Some(xml) = session.xml_mut() {
            // XML DA 的 REBOOT(DISCONNECT) 等价于 XFlash SHUTDOWN。
            XmlDa::new(xml).reboot(true)?;
        } else {
            return Err(Error::protocol("DA 会话不存在，无法发送重启命令"));
        }
        // 设备收到 SHUTDOWN 后会自己断电重启，随后从 PID 0x2001 消失。
        // 🔴 这里**不**清空 session：会话对象的销毁统一由 close_session / 析构负责；
        //    但 is_usable() 在 SHUTDOWN 成功后**仍是 true**（它不是"设备还在"
        //    的探针），所以重新接线必须走 open_and_boot()。
        self.log("success", "已发送重启命令，设备将回到系统");
        Ok(())
    }

    fn job_fail(&self, message: &str, row: i32) -> Error {
        self.row_status(row, "失败");
        self.log("error", message);
        Error::invalid_input(message.to_string())
    }
}

// ── 内部辅助 ───────────────────────────────────────────────────────────────

/// DA 文件头带 `MTK_DA_v6` 时，stage2 必须走 XML DA；解析失败返回 false，让真正的
/// boot 流程给出原始解析错误，不在这里吞掉。
fn da_file_prefers_xml(da_path: &str) -> bool {
    if da_path.trim().is_empty() {
        return false;
    }
    crate::da_file::parse_da_file(Path::new(da_path))
        .ok()
        .and_then(|entries| entries.first().map(|entry| entry.v6))
        .unwrap_or(false)
}

/// XFlash 的 UFS target.label 是 `UFS-BOOT1` 这类语义名，而 XML DA 的存储参数是
/// `UFS-LU1` 这种物理 LUN 名（见 [`XmlDa::storage_name_for_lun`]）。写/读/擦除
/// 走 XML 路径时必须转换，否则只有 LUN0 能对上。
fn xml_storage_name(target: &DaTarget) -> String {
    match target.label.as_str() {
        "UFS-BOOT1" => "UFS-LU1".to_string(),
        "UFS-BOOT2" => "UFS-LU2".to_string(),
        "UFS-RPMB" => "UFS-LU3".to_string(),
        other => other.to_string(),
    }
}

/// 以已连接的会话引导 DA（experimental_xml_da = 走 XML DA 实验路径）。
/// session 由调用方借出，da_path 等配置由调用方拆借 —— 互不冲突。
fn boot_da_session(
    session: &mut MtkDeviceSession,
    da_path: &str,
    preloader_path: &str,
    experimental_xml_da: bool,
) -> Result<()> {
    if experimental_xml_da {
        session.boot_da_xml(Path::new(da_path), None)
    } else {
        let preloader = (!preloader_path.is_empty()).then(|| Path::new(preloader_path));
        session.boot_da(Path::new(da_path), preloader)
    }
}

/// XML `WRITE-FLASH` 需要按 512 字节补齐；文件已读完时补零，不把整张镜像读进内存。
struct ZeroPaddingReader<'a> {
    inner: &'a mut std::fs::File,
    remaining: u64,
    zero_remaining: u64,
}

impl<'a> ZeroPaddingReader<'a> {
    fn new(inner: &'a mut std::fs::File, data_len: u64, zero_len: u64) -> Self {
        Self { inner, remaining: data_len, zero_remaining: zero_len }
    }
}

impl std::io::Read for ZeroPaddingReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.remaining > 0 {
            let want = (self.remaining.min(buf.len() as u64)) as usize;
            let n = std::io::Read::read(self.inner, &mut buf[..want])?;
            if n == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "镜像在写入过程中提前结束",
                ));
            }
            self.remaining -= n as u64;
            return Ok(n);
        }
        if self.zero_remaining > 0 {
            let n = (self.zero_remaining.min(buf.len() as u64)) as usize;
            buf[..n].fill(0);
            self.zero_remaining -= n as u64;
            return Ok(n);
        }
        Ok(0)
    }
}

/// 擦除（XML DA 没有独立的 FORMAT 命令）：给 WRITE-FLASH 供应全零数据。
struct ZeroReader {
    remaining: u64,
}

impl std::io::Read for ZeroReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.remaining == 0 || buf.is_empty() {
            return Ok(0);
        }
        let n = (self.remaining.min(buf.len() as u64)) as usize;
        buf[..n].fill(0);
        self.remaining -= n as u64;
        Ok(n)
    }
}

fn xflash_stream_to_device(
    job: &MtkJob,
    target: &DaTarget,
    xflash: &mut crate::xflash::XflashSession,
    out: &mut std::fs::File,
) -> Result<()> {
    xflash.read_to_device(job.addr, job.size, target.storage, target.part_type, out)
}

fn read_tmp_path(target: &str) -> PathBuf {
    let mut s = target.to_string();
    s.push_str(".kun-mtk-tmp");
    PathBuf::from(s)
}

/// 原子提交：优先 rename 覆盖；不支持覆盖 rename 的平台上退化为「先删后 rename」
/// （Windows 上 rename 不覆盖已存在目标，这是 std 的平台差异，不是我们能选的）。
pub fn atomic_commit(tmp: &Path, target: &Path) -> Result<()> {
    match std::fs::rename(tmp, target) {
        Ok(()) => Ok(()),
        Err(first) => {
            if !target.exists() {
                return Err(Error::io(format!(
                    "rename {} → {} 失败：{first}",
                    tmp.display(),
                    target.display()
                )));
            }
            // Windows rename 不覆盖已存在目标：先把旧文件挪成备份，再放新文件，
            // 失败时把备份挪回去 —— 绝不先删旧文件（删完再 rename 失败会丢原文件）。
            let backup = target.with_extension("kun-mtk-bak");
            let _ = std::fs::remove_file(&backup);
            std::fs::rename(target, &backup).map_err(|e| {
                Error::io(format!(
                    "无法备份已存在的目标文件 {}：{e}",
                    target.display()
                ))
            })?;
            match std::fs::rename(tmp, target) {
                Ok(()) => {
                    let _ = std::fs::remove_file(&backup);
                    Ok(())
                }
                Err(second) => {
                    let _ = std::fs::rename(&backup, target);
                    Err(Error::io(format!(
                        "rename {} → {} 失败：{first} / {second}",
                        tmp.display(),
                        target.display()
                    )))
                }
            }
        }
    }
}

/// 校验作业列表：空列表 / region 无法映射 / 容量未对齐 / 溢出。
pub fn validate_jobs(jobs: &[MtkJob]) -> std::result::Result<Vec<DaTarget>, JobValidationError> {
    if jobs.is_empty() {
        return Err(JobValidationError { message: "作业列表为空".to_string(), row: -1 });
    }
    let mut targets = Vec::with_capacity(jobs.len());
    for job in jobs {
        let target = region_to_target(&job.region, job.storage).ok_or_else(|| JobValidationError {
            message: format!("{}：无法把 region「{}」映射到 DA 目标", job.name, job.region),
            row: job.row,
        })?;
        if job.size == 0
            || job.addr % 512 != 0
            || job.size % 512 != 0
            || job.size > u64::MAX - job.addr
        {
            return Err(JobValidationError {
                message: format!("{}：分区容量为零、未按 512 对齐或地址/长度溢出", job.name),
                row: job.row,
            });
        }
        targets.push(target);
    }
    Ok(targets)
}

/// Android sparse 镜像魔数（小端）：0xED26FF3A。
pub fn is_sparse_magic(header: &[u8; 4]) -> bool {
    u32::from_le_bytes(*header) == 0xED26FF3A
}

/// Whole-file sparse 魔数检查（预检后二次复核用）。
pub fn is_sparse_bytes(bytes: &[u8]) -> bool {
    bytes.len() >= 4 && bytes[..4].try_into().map(is_sparse_magic).unwrap_or(false)
}

fn read_file_header(path: &Path, out: &mut [u8; 4]) -> Option<()> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).ok()?;
    file.read_exact(out).ok()?;
    Some(())
}

pub fn human_bytes(bytes: u64) -> String {
    const UNITS: &[&str] = &["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.2} {}", UNITS[unit])
    }
}



#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::DaStorage;

    fn emmc_job(row: i32) -> MtkJob {
        MtkJob {
            row,
            name: "boot".to_string(),
            file_path: String::new(),
            addr: 0x100000,
            size: 0x200000,
            region: "EMMC_BOOT_1".to_string(),
            storage: StorageType::Emmc,
        }
    }

    #[test]
    fn validate_jobs_rejects_empty_list() {
        let err = validate_jobs(&[]).unwrap_err();
        assert_eq!(err.row, -1);
        assert!(err.message.contains("作业列表为空"));
    }

    #[test]
    fn validate_jobs_rejects_bad_region() {
        let mut job = emmc_job(3);
        job.region = "NOT_A_REGION".to_string();
        job.storage = StorageType::None;
        let err = validate_jobs(&[job]).unwrap_err();
        assert_eq!(err.row, 3);
        assert!(err.message.contains("无法把 region"));
    }

    #[test]
    fn validate_jobs_rejects_misaligned_and_zero_size() {
        let mut job = emmc_job(0);
        job.size = 1000; // 非 512 对齐
        let err = validate_jobs(&[job]).unwrap_err();
        assert!(err.message.contains("对齐"));

        let mut job = emmc_job(1);
        job.size = 0;
        assert!(validate_jobs(&[job]).is_err());

        let mut job = emmc_job(2);
        job.addr = 0x100; // 非 512 对齐地址
        assert!(validate_jobs(&[job]).is_err());
    }

    #[test]
    fn validate_jobs_maps_emmc_region() {
        let targets = validate_jobs(&[emmc_job(7)]).unwrap();
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].storage, DaStorage::Emmc);
        assert_eq!(targets[0].part_type, crate::types::EmmcPartitionType::Boot1 as u32);
        assert_eq!(targets[0].label, "EMMC-BOOT1");
    }

    #[test]
    fn xml_storage_names_use_ufs_physical_lun_names() {
        let mut job = emmc_job(0);
        job.region = "UFS_LU1".to_string();
        job.storage = StorageType::Ufs;
        let targets = validate_jobs(&[job]).unwrap();
        assert_eq!(targets[0].label, "UFS-BOOT1");
        assert_eq!(xml_storage_name(&targets[0]), "UFS-LU1");
        assert_eq!(xml_storage_name(&validate_jobs(&[emmc_job(0)]).unwrap()[0]), "EMMC-BOOT1");
    }

    #[test]
    fn sparse_magic_detection() {
        assert!(is_sparse_magic(&0xED26FF3Au32.to_le_bytes()));
        assert!(!is_sparse_magic(&[0u8; 4]));
        assert!(is_sparse_bytes(&[0x3A, 0xFF, 0x26, 0xED, 0x00]));
        assert!(!is_sparse_bytes(&[0x3A, 0xFF, 0x26]));
    }

    #[test]
    fn human_bytes_formats() {
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(1024), "1.00 KB");
        assert_eq!(human_bytes(5 * 1024 * 1024), "5.00 MB");
    }

    #[test]
    fn atomic_commit_replaces_existing_target() {
        let dir = std::env::temp_dir().join(format!("kun_mtk_worker_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tmp = dir.join("out.bin.kun-mtk-tmp");
        let target = dir.join("out.bin");
        std::fs::write(&target, b"old").unwrap();
        std::fs::write(&tmp, b"new data").unwrap();
        atomic_commit(&tmp, &target).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"new data");
        assert!(!tmp.exists());
        std::fs::remove_file(&target).ok();
        std::fs::remove_dir(&dir).ok();
    }

    #[test]
    fn stage_from_pid_used_for_diagnostics() {
        assert_eq!(crate::device::stage_from_pid(0x2001), crate::types::DeviceStage::Da);
    }
}
