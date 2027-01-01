//! `worker` — MTK 会话的刷写编排（BROM 握手 → 引导 DA → 分区读写擦 → 重启）。
//!
//! 所有方法都是**同步阻塞**的，由调用方决定在哪个线程跑。取消信号是共享的
//! [`Arc<AtomicBool>`]：`request_cancel()` 直接设置，长循环里轮询。
//!
//! 协议细节全部在 [`crate::connection`] / [`crate::da`] / [`crate::session`]；
//! 本文件只做编排：端口选择、DA 选择、作业校验、原子落盘、UI 回调（log / progress /
//! row_status / gpt_read）。

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use kun_core::{Error, Result};

use crate::connection::Connection;
use crate::da::RebootMode;
use crate::devinfo::{DaInfo, DevicePartition};
use crate::port::serial::SerialPort;
use crate::port::{ConnectionType, Port};
use crate::session::{boot_with_da, BootConfig, DaSession};
use crate::types::{
    region_to_target, DaStorage, DaTarget, LogFn, ProgressFn, StorageType,
};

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
    /// 按分区名写入（可选；非空时走 `Download` / `WRITE-PARTITION`，忽略 addr/region）。
    pub partition: String,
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
            partition: String::new(),
        }
    }
}

/// 行级刷写状态。
///
/// 对齐参考实现（Alderbridge / Sakura）的 `RowStatus` 枚举：一行分区在
/// 一轮读写/擦除中只会经历 无状态 → 进行中 → 完成 / 失败。
/// 「等待中（排队）」由调用方在作业开始前自行铺上，不属于 worker 的职责。
/// `as_str()` 的值就是 NDJSON 事件 `mtkRowStatus.data.status` 的取值。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowStatus {
    /// 正在写 / 读 / 擦这一行
    Running,
    /// 这一行已完成
    Ok,
    /// 这一行失败（本轮中止）
    Fail,
}

impl RowStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            RowStatus::Running => "running",
            RowStatus::Ok => "ok",
            RowStatus::Fail => "fail",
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
    session: Option<DaSession>,
    com_port: String,
    da_path: String,
    preloader_path: String,
    auth_path: String,
    da_ready: bool,
    experimental_xml_da: bool,
    verbose: bool,
    usb_log: bool,
    cancel: Arc<AtomicBool>,
    log_fn: Option<Arc<dyn Fn(&str, &str)>>,
    progress_fn: Option<Arc<dyn Fn(u64, u64)>>,
    row_status_fn: Option<Box<dyn Fn(i32, RowStatus)>>,
    gpt_read_fn: Option<Box<dyn Fn(bool, u32, u32, &[u8], &str)>>,
    /// BROM 串口波特率（`None` = 库默认 115200）。
    baud_rate: Option<u32>,
    /// 传输包间隔（毫秒）。兼容模式 = 3ms，正常 = 0。
    packet_delay_ms: u64,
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
            auth_path: String::new(),
            da_ready: false,
            experimental_xml_da: false,
            verbose: false,
            usb_log: false,
            cancel: Arc::new(AtomicBool::new(false)),
            log_fn: None,
            progress_fn: None,
            row_status_fn: None,
            gpt_read_fn: None,
            baud_rate: None,
            packet_delay_ms: 0,
        }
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
        self.log_fn = Some(Arc::from(log));
    }

    /// 设置进度回调：(已完成字节, 总字节)。
    pub fn set_progress_fn(&mut self, progress: ProgressFn) {
        self.progress_fn = Some(Arc::from(progress));
    }

    /// 表格行状态回调（row, 状态）。一行开始写/读/擦时回调 [`RowStatus::Running`]，
    /// 结束回调 [`RowStatus::Ok`]，失败回调 [`RowStatus::Fail`]。
    pub fn set_row_status_fn(&mut self, f: Box<dyn Fn(i32, RowStatus)>) {
        self.row_status_fn = Some(f);
    }

    /// GPT 读回结果回调（与 C++ 的 gptRead 信号同口径）：
    /// (ok, lun, sector_size, data, message)。
    pub fn set_gpt_read_fn(&mut self, f: Box<dyn Fn(bool, u32, u32, &[u8], &str)>) {
        self.gpt_read_fn = Some(f);
    }

    /// 可选认证/签名文件（DA SLA 用）。
    pub fn set_auth_file(&mut self, path: &str) {
        self.auth_path = path.to_string();
    }

    /// DA 侧详细日志（DEBUG 级；BROM 下仍恒用 INFO）。
    pub fn set_verbose(&mut self, verbose: bool) {
        self.verbose = verbose;
    }

    /// DA 日志走 USB 输出（默认 UART）。
    pub fn set_usb_log(&mut self, usb_log: bool) {
        self.usb_log = usb_log;
    }

    /// 实验开关：即使 DA 不是 v6 也按 XML（文本）协议走；默认由 DA 文件头决定。
    pub fn set_experimental_xml_da(&mut self, enabled: bool) {
        if self.experimental_xml_da == enabled {
            return;
        }
        self.experimental_xml_da = enabled;
        self.log(
            "warning",
            if enabled {
                "已强制 XML DA 协议（按 XML V6 文本命令走）：引导失败后设备需重新拔插回 BROM"
            } else {
                "已关闭强制 XML：协议由 DA 文件版本决定（v5 → XFlash / v6 → XML）"
            },
        );
    }

    fn log(&self, level: &str, message: impl AsRef<str>) {
        if let Some(log) = &self.log_fn {
            log(level, message.as_ref());
        }
    }

    fn row_status(&self, row: i32, status: RowStatus) {
        if row >= 0 {
            if let Some(row_fn) = &self.row_status_fn {
                row_fn(row, status);
            }
        }
    }

    /// 当前已引导 DA 的读数（未连接 / 未引导时为 None）。
    pub fn info(&self) -> Option<&DaInfo> {
        self.session.as_ref().map(|s| s.info())
    }

    /// 当前 DA 协议名（"XFlash" / "XML"）。
    pub fn protocol_name(&self) -> Option<&'static str> {
        self.session.as_ref().map(|s| s.protocol_name())
    }

    /// 释放会话。必须与后续使用发生在同一线程。
    pub fn close_session(&mut self) {
        if let Some(mut s) = self.session.take() {
            s.close();
        }
        self.da_ready = false;
        self.reset_cancel();
    }

    /// 失败/取消后释放会话：禁止复用失效的 RAW 通道；com_port 保留用于重新发现。
    fn release_session(&mut self, reason: &str) {
        if let Some(mut s) = self.session.take() {
            s.close();
            self.log(
                "warning",
                format!("MTK 会话已释放（{reason}）：RAW 通道不可复用，请重新连接设备"),
            );
        }
        self.da_ready = false;
    }

    fn boot_config(&self) -> BootConfig {
        BootConfig {
            da_path: self.da_path.clone(),
            preloader_path: self.preloader_path.clone(),
            auth_path: self.auth_path.clone(),
            force_xml: self.experimental_xml_da,
            verbose: self.verbose,
            usb_log: self.usb_log,
            cancel: Some(Arc::clone(&self.cancel)),
            log: self.log_fn.clone(),
            progress: self.progress_fn.clone(),
        }
    }

    /// 打开端口 → BROM 握手 → 读芯片读数（hw code / hw sw ver / soc id）。
    fn connect_brom(&self) -> Result<(Connection, DaInfo)> {
        let raw = SerialPort::open(&self.com_port, self.baud_rate, ConnectionType::Brom)?;
        let port: Box<dyn Port> = if self.packet_delay_ms > 0 {
            Box::new(DelayedPort::new(Box::new(raw), self.packet_delay_ms))
        } else {
            Box::new(raw)
        };
        let mut conn = Connection::new(port);
        conn.set_cancel(Arc::clone(&self.cancel));
        self.log("info", format!("向 {} 发送 BROM 握手序列…", self.com_port));
        conn.handshake()?;
        let hw_code = conn.get_hw_code()?;
        let mut info = DaInfo {
            hw_code,
            ..Default::default()
        };
        if let Ok((sub, hw_ver, sw_ver)) = conn.get_hw_sw_ver() {
            info.hw_sub_code = sub;
            info.hw_version = hw_ver;
            info.sw_version = sw_ver;
        }
        if let Ok(soc) = conn.get_soc_id() {
            info.soc_id = soc;
        }
        Ok((conn, info))
    }

    /// 打开 BROM 口 → 握手 → 读 HW code → 引导 DA（da_path 为空则只连不引导）。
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
        if let Some(mut s) = self.session.take() {
            s.close();
        }
        self.da_ready = false;

        let (conn, info) = self.connect_brom()?;
        let hw_code = info.hw_code;
        self.log(
            "success",
            format!("BROM 握手成功：{com_port}（HW code 0x{hw_code:04X}）"),
        );

        if self.da_path.is_empty() {
            self.log("info", "尚未指定 DA 文件，无法刷写分区");
            return Ok(hw_code);
        }

        let cfg = self.boot_config();
        match boot_with_da(conn, &cfg, info) {
            Ok(session) => {
                self.da_ready = true;
                self.session = Some(session);
                Ok(hw_code)
            }
            Err(e) => {
                if self.cancelled() {
                    return Err(Error::cancelled());
                }
                // BROM 握手是成功的；失败发生在 DA 引导阶段，说清楚。
                self.log(
                    "error",
                    format!("DA 引导失败（BROM 握手是成功的）：{}", e.message),
                );
                self.da_ready = false;
                self.session = None;
                Err(e)
            }
        }
    }

    /// 引导 DA（若尚未引导）—— 供「连接」与「下载」之间的显式步骤。
    pub fn boot_da(&mut self, da_path: &str, preloader_path: &str) -> Result<()> {
        self.reset_cancel();
        if !da_path.is_empty() {
            self.da_path = da_path.to_string();
        }
        self.preloader_path = preloader_path.to_string();
        if self.session.as_ref().is_some_and(DaSession::is_healthy) {
            self.da_ready = true;
            return Ok(());
        }
        if self.com_port.is_empty() {
            return Err(Error::invalid_input("尚未连接设备"));
        }
        let port = self.com_port.clone();
        let da = self.da_path.clone();
        let pre = self.preloader_path.clone();
        self.open_and_boot(&port, &da, &pre)?;
        if !self.da_ready {
            return Err(Error::invalid_input("未指定 DA 文件，无法引导 DA"));
        }
        Ok(())
    }

    /// 确保会话 + DA 已就绪；会话失效时释放并明确报错（必要时可尝试自动重连）。
    fn ensure_ready(&mut self) -> Result<()> {
        if self.cancelled() {
            self.release_session("用户取消");
            return Err(Error::cancelled());
        }
        if let Some(session) = self.session.as_ref() {
            if session.is_healthy() && self.da_ready {
                return Ok(());
            }
            self.release_session("DA 会话已失效");
        }
        if self.com_port.is_empty() {
            return Err(Error::invalid_input("尚未连接设备"));
        }
        if self.da_path.is_empty() {
            return Err(Error::invalid_input("刷写分区需要 DA 高速通道，请先选择 DA 文件"));
        }
        // 重新发现端口：失败后设备可能换了口号或停在 DA 模式。
        match crate::device::find_mtk_device(crate::types::DeviceStage::Disconnected) {
            Some(fresh) if !fresh.com_port.is_empty() && !fresh.com_port.eq_ignore_ascii_case(&self.com_port) => {
                self.log(
                    "info",
                    format!(
                        "重新发现设备：{} 在 {}（上次是 {}），按新口号重连",
                        fresh.stage.name(),
                        fresh.com_port,
                        self.com_port
                    ),
                );
                self.com_port = fresh.com_port;
            }
            None => {
                if crate::device::find_mtk_device(crate::types::DeviceStage::Da).is_some() {
                    return Err(Error::transport(
                        "设备当前停在 DA 模式，无法直接回到 BROM 握手：请把设备断电重插（关机后按住音量键插入）进入 BROM 后重试",
                    ));
                }
            }
            _ => {}
        }
        let port = self.com_port.clone();
        let da = self.da_path.clone();
        let pre = self.preloader_path.clone();
        self.open_and_boot(&port, &da, &pre)?;
        if self.session.is_none() {
            return Err(Error::protocol("DA 会话未就绪（未指定 DA 文件或引导失败）"));
        }
        Ok(())
    }

    // ── 作业级操作 ─────────────────────────────────────────────────────────────

    /// 写入一批分区（顺序执行；任何一步失败都终止整批并释放会话）。
    /// 成功返回写入完成的分区数。
    pub fn write_jobs(&mut self, jobs: &[MtkJob]) -> Result<usize> {
        self.reset_cancel();
        let targets = self.validate_jobs(jobs).map_err(|e| {
            self.row_status(e.row, RowStatus::Fail);
            self.log("error", &e.message);
            Error::invalid_input(e.message)
        })?;

        // 整批镜像在任何写命令之前检查，避免中途才发现坏路径。
        struct Source {
            bytes_len: u64,
            padded_len: u64,
            path: PathBuf,
        }
        let mut sources = Vec::with_capacity(jobs.len());
        for job in jobs {
            if self.cancelled() {
                self.release_session("用户取消");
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
            if padded > job.size || job.size > u64::MAX - job.addr {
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
            sources.push(Source {
                bytes_len: length,
                padded_len: padded,
                path: path.to_path_buf(),
            });
        }

        self.ensure_ready()?;

        let mut done = 0usize;
        for (index, job) in jobs.iter().enumerate() {
            if self.cancelled() {
                self.release_session("用户取消");
                return Err(Error::cancelled());
            }
            let source = &sources[index];
            let target = &targets[index];
            let mut file = std::fs::File::open(&source.path).map_err(|e| {
                self.job_fail(&format!("{}：镜像在预检后无法重新打开（{e}）", job.name), job.row)
            })?;
            use std::io::Seek as _;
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
            self.row_status(job.row, RowStatus::Running);
            let by_name = !job.partition.is_empty();
            let write_size = source.padded_len;
            if by_name {
                self.log(
                    "info",
                    format!(
                        "[{}] 开始按分区名写入：partition={}，{} 字节（原镜像 {} 字节，末 512 补零）",
                        job.name, job.partition, write_size, source.bytes_len
                    ),
                );
            } else {
                self.log(
                    "info",
                    format!(
                        "[{}] 开始写入：0x{:x}，{} 字节 → {}（parttype={}）",
                        job.name, job.addr, source.bytes_len, target.label, target.part_type
                    ),
                );
            }
            let result = {
                let session = self.session.as_mut().expect("ensure_ready 后会话存在");
                if by_name {
                    let part_name = job.partition.clone();
                    // 用设备分区表里的真实容量做上限校验（找不到就按 job.size）
                    let part_size = match session.find_partition(&part_name) {
                        Ok(p) => p.size,
                        Err(_) => job.size,
                    };
                    if write_size > part_size {
                        Err(Error::invalid_input(format!(
                            "{}：镜像含 512 补齐后为 {write_size} 字节，超过分区 {part_name} 的容量 {part_size}",
                            job.name
                        )))
                    } else {
                        session.write_partition_by_name(&part_name, write_size, &mut file)
                    }
                } else {
                    session.write_flash(job.addr, write_size, target, &mut file)
                }
            };
            match result {
                Ok(()) => {}
                Err(e) => {
                    let final_err = if self.cancelled() { Error::cancelled() } else { e };
                    self.release_session("写入失败");
                    return Err(self.job_fail(&format!("{}：{}", job.name, final_err.message), job.row));
                }
            }
            done += 1;
            self.row_status(job.row, RowStatus::Ok);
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
            self.row_status(e.row, RowStatus::Fail);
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
                self.release_session("用户取消");
                return Err(Error::cancelled());
            }
            let target = &targets[index];
            let tmp_path = read_tmp_path(&job.file_path);
            self.row_status(job.row, RowStatus::Running);
            self.log(
                "info",
                format!(
                    "[{}] 开始读回：0x{:x}，{} 字节 ← {}",
                    job.name, job.addr, job.size, target.label
                ),
            );
            let read_result = (|| -> Result<u64> {
                let session = self.session.as_mut().expect("ensure_ready 后会话存在");
                let mut file = std::fs::File::create(&tmp_path).map_err(|e| {
                    Error::io(format!("{}：无法创建临时文件 {}：{e}", job.name, tmp_path.display()))
                })?;
                let mut cw = CountingWriter::new(&mut file);
                let result = session.read_flash(job.addr, job.size, target, &mut cw);
                match result {
                    Ok(()) => {
                        let written = cw.written();
                        drop(cw);
                        file.sync_all().map_err(|e| {
                            Error::io(format!("{}：临时文件落盘失败：{e}", job.name))
                        })?;
                        drop(file);
                        atomic_commit(&tmp_path, Path::new(&job.file_path)).map_err(|e| {
                            Error::io(format!("{}：读回文件提交失败：{}", job.name, e.message))
                        })?;
                        Ok(written)
                    }
                    Err(e) => {
                        drop(cw);
                        drop(file);
                        let _ = std::fs::remove_file(&tmp_path);
                        Err(e)
                    }
                }
            })();
            match read_result {
                Ok(_) => {}
                Err(e) => {
                    let final_err = if self.cancelled() { Error::cancelled() } else { e };
                    self.release_session("读回失败");
                    return Err(self.job_fail(&format!("{}：{}", job.name, final_err.message), job.row));
                }
            }
            done += 1;
            self.row_status(job.row, RowStatus::Ok);
            self.log(
                "success",
                format!("[{}] 读回 {} 字节 → {}", job.name, job.size, job.file_path),
            );
        }
        self.log("success", format!("读回完成：{done} 个分区"));
        Ok(done)
    }

    /// 擦除（按物理地址/区域）。与写入一样走 DA 高速通道，**不可回滚**。
    pub fn format_jobs(&mut self, jobs: &[MtkJob]) -> Result<usize> {
        self.reset_cancel();
        let targets = self.validate_jobs(jobs).map_err(|e| {
            self.row_status(e.row, RowStatus::Fail);
            self.log("error", &e.message);
            Error::invalid_input(e.message)
        })?;
        self.ensure_ready()?;

        let mut done = 0usize;
        for (index, job) in jobs.iter().enumerate() {
            if self.cancelled() {
                self.release_session("用户取消");
                return Err(Error::cancelled());
            }
            let target = &targets[index];
            self.row_status(job.row, RowStatus::Running);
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
                session.erase_flash(job.addr, job.size, target)
            };
            match result {
                Ok(()) => {}
                Err(e) => {
                    let final_err = if self.cancelled() { Error::cancelled() } else { e };
                    self.release_session("擦除失败");
                    return Err(self.job_fail(&format!("{}：{}", job.name, final_err.message), job.row));
                }
            }
            done += 1;
            self.row_status(job.row, RowStatus::Ok);
            self.log(
                "success",
                format!("[{}] 擦除完成（{}）", job.name, human_bytes(job.size)),
            );
        }
        self.log("success", format!("擦除完成：{done} 个分区"));
        Ok(done)
    }

    // ── 设备分区表 / 按名操作 ─────────────────────────────────────────────────

    /// 读取设备分区表（从设备 GPT 解析；读不到则默认布局）。
    pub fn list_partitions(&mut self) -> Result<Vec<DevicePartition>> {
        self.reset_cancel();
        self.ensure_ready()?;
        let session = self.session.as_mut().expect("ensure_ready 后会话存在");
        session.get_partitions()
    }

    /// 按分区名读回到本地文件（原子落盘）。返回实际写入的字节数。
    pub fn read_partition_to_file(&mut self, name: &str, out_path: &str) -> Result<u64> {
        self.reset_cancel();
        self.ensure_ready()?;
        self.row_status(-1, RowStatus::Running);
        let tmp_path = read_tmp_path(out_path);
        let outcome = (|| -> Result<u64> {
            let part = {
                let session = self.session.as_mut().expect("ensure_ready 后会话存在");
                session.find_partition(name)?
            };
            self.log(
                "info",
                format!(
                    "[{}] 开始读回：0x{:x}，{} 字节 ← {}",
                    part.name,
                    part.address,
                    human_bytes(part.size),
                    part.target.label
                ),
            );
            let mut file = std::fs::File::create(&tmp_path)
                .map_err(|e| Error::io(format!("无法创建临时文件 {}：{e}", tmp_path.display())))?;
            let mut cw = CountingWriter::new(&mut file);
            let res = {
                let session = self.session.as_mut().expect("ensure_ready 后会话存在");
                session.read_partition(&part, &mut cw)
            };
            match res {
                Ok(()) => {
                    let written = cw.written();
                    drop(cw);
                    file.sync_all()
                        .map_err(|e| Error::io(format!("临时文件落盘失败：{e}")))?;
                    drop(file);
                    atomic_commit(&tmp_path, Path::new(out_path))
                        .map_err(|e| Error::io(format!("读回文件提交失败：{}", e.message)))?;
                    Ok(written)
                }
                Err(e) => {
                    drop(cw);
                    drop(file);
                    let _ = std::fs::remove_file(&tmp_path);
                    Err(e)
                }
            }
        })();
        match outcome {
            Ok(n) => {
                self.log("success", format!("[{name}] 读回完成：{n} 字节 → {out_path}"));
                Ok(n)
            }
            Err(e) => {
                if !self.session.as_ref().is_some_and(DaSession::is_healthy) {
                    self.release_session("按名读取失败");
                }
                Err(e)
            }
        }
    }

    /// 按物理地址/区域读回到本地文件（原子落盘）。返回实际写入的字节数。
    pub fn read_region_to_file(
        &mut self,
        addr: u64,
        size: u64,
        region: &str,
        storage_hint: StorageType,
        out_path: &str,
    ) -> Result<u64> {
        self.reset_cancel();
        if size == 0 || size % 512 != 0 || addr % 512 != 0 {
            return Err(Error::invalid_input("读取地址/长度必须非零且按 512 对齐"));
        }
        self.ensure_ready()?;
        let tmp_path = read_tmp_path(out_path);
        let outcome = (|| -> Result<u64> {
            let target: DaTarget = {
                let session = self.session.as_mut().expect("ensure_ready 后会话存在");
                let detected = session.storage().map(|s| s.storage_type());
                if region.is_empty() {
                    session
                        .storage()
                        .map(|s| s.user_target())
                        .ok_or_else(|| Error::invalid_input("未指定 region 且未能探测到存储类型（eMMC/UFS）"))?
                } else {
                    let hint = if storage_hint != StorageType::None {
                        storage_hint
                    } else {
                        detected.unwrap_or(StorageType::None)
                    };
                    region_to_target(region, hint).ok_or_else(|| {
                        Error::invalid_input(format!("无法把 region「{region}」映射到 DA 目标（请手选存储类型）"))
                    })?
                }
            };
            self.log(
                "info",
                format!("开始读回：0x{addr:x}，{} 字节 ← {}", human_bytes(size), target.label),
            );
            let mut file = std::fs::File::create(&tmp_path)
                .map_err(|e| Error::io(format!("无法创建临时文件 {}：{e}", tmp_path.display())))?;
            let mut cw = CountingWriter::new(&mut file);
            let res = {
                let session = self.session.as_mut().expect("ensure_ready 后会话存在");
                session.read_flash(addr, size, &target, &mut cw)
            };
            match res {
                Ok(()) => {
                    let written = cw.written();
                    drop(cw);
                    file.sync_all()
                        .map_err(|e| Error::io(format!("临时文件落盘失败：{e}")))?;
                    drop(file);
                    atomic_commit(&tmp_path, Path::new(out_path))
                        .map_err(|e| Error::io(format!("读回文件提交失败：{}", e.message)))?;
                    Ok(written)
                }
                Err(e) => {
                    drop(cw);
                    drop(file);
                    let _ = std::fs::remove_file(&tmp_path);
                    Err(e)
                }
            }
        })();
        match outcome {
            Ok(n) => {
                self.log("success", format!("读回完成：{n} 字节 → {out_path}"));
                Ok(n)
            }
            Err(e) => {
                if !self.session.as_ref().is_some_and(DaSession::is_healthy) {
                    self.release_session("按地址读取失败");
                }
                Err(e)
            }
        }
    }

    /// 按分区名擦除（`FormatPartition` / `ERASE-PARTITION`，整分区，不可回滚）。
    pub fn erase_partition_by_name(&mut self, name: &str) -> Result<()> {
        self.reset_cancel();
        self.ensure_ready()?;
        self.row_status(-1, RowStatus::Running);
        let outcome = (|| -> Result<()> {
            let part = {
                let session = self.session.as_mut().expect("ensure_ready 后会话存在");
                session.find_partition(name)?
            };
            self.log(
                "warning",
                format!(
                    "[{}] 开始擦除：{}（{}）→ {}",
                    part.name,
                    human_bytes(part.size),
                    part.target.label,
                    if part.address > 0 { format!("0x{:x}", part.address) } else { "分区名".to_string() }
                ),
            );
            let session = self.session.as_mut().expect("ensure_ready 后会话存在");
            session.format_partition_by_name(&part.name, part.size)
        })();
        match outcome {
            Ok(()) => {
                self.row_status(-1, RowStatus::Ok);
                self.log("success", format!("[{name}] 擦除完成"));
                Ok(())
            }
            Err(e) => {
                if !self.session.as_ref().is_some_and(DaSession::is_healthy) {
                    self.release_session("按名擦除失败");
                }
                Err(e)
            }
        }
    }

    // ── GPT 读回 ───────────────────────────────────────────────────────────────

    /// 读设备分区表：从 LBA0 起读 1 MiB，交给 UI 解析 GPT。
    /// storage_type 是 `StaticStorageType as u32`（0=未知 → 用 DA 探测到的存储；其余值权威）。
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

        let outcome = (|| -> Result<(String, Vec<u8>)> {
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
            let storage = if requested != StorageType::None {
                requested
            } else {
                session
                    .storage()
                    .map(|s| s.storage_type())
                    .unwrap_or(StorageType::None)
            };
            if storage == StorageType::None {
                return Err(Error::invalid_input(
                    "未能探测到存储类型（eMMC/UFS）：请手选存储类型后重试",
                ));
            }
            let target = crate::types::lun_to_target(storage, lun)
                .ok_or_else(|| Error::invalid_input("LUN 越界或不支持的存储类型"))?;
            let label = target.label.clone();
            let mut data = Vec::with_capacity(GPT_READ_BYTES as usize);
            session.read_flash(0, GPT_READ_BYTES, &target, &mut data)?;
            Ok((label, data))
        })();

        match outcome {
            Ok((label, data)) => {
                self.log(
                    "success",
                    format!(
                        "{label}：已读取分区表 {} 字节（LUN {lun}）",
                        human_bytes(data.len() as u64)
                    ),
                );
                finish(self, true, &data, "");
                Ok((lun, sector_size, data))
            }
            Err(e) => {
                let session_still_usable = self.session.as_ref().is_some_and(DaSession::is_healthy);
                let message = if session_still_usable {
                    format!(
                        "{} —— DA 会话仍可用，可换 LUN 或存储类型后直接重试，无需重新连接",
                        e.message
                    )
                } else {
                    self.release_session("读取分区表失败");
                    format!("{} —— DA 会话已失效，请重新连接并引导 DA", e.message)
                };
                finish(self, false, &[], &message);
                Err(Error::new(e.kind, message))
            }
        }
    }

    // ── 重启 / 关机 ────────────────────────────────────────────────────────────

    /// DA SHUTDOWN：让设备重启回系统。
    pub fn shutdown_device(&mut self) -> Result<()> {
        self.reset_cancel();
        if self.session.is_none() || !self.da_ready {
            return Err(Error::invalid_input("尚未连接设备，无法发送重启命令"));
        }
        let session = self.session.as_mut().expect("session 存在");
        session.shutdown()?;
        self.log("success", "已发送重启命令，设备将回到系统");
        Ok(())
    }

    /// 按指定模式重启（normal / fastboot）。执行后会话不可复用。
    pub fn reboot_device(&mut self, mode: RebootMode) -> Result<()> {
        self.reset_cancel();
        if self.session.is_none() || !self.da_ready {
            return Err(Error::invalid_input("尚未连接设备，无法发送重启命令"));
        }
        let session = self.session.as_mut().expect("session 存在");
        session.reboot(mode)?;
        self.log(
            "success",
            format!("已发送重启命令（模式：{}）", mode.as_str()),
        );
        self.da_ready = false;
        self.session = None;
        Ok(())
    }

    fn validate_jobs(&self, jobs: &[MtkJob]) -> std::result::Result<Vec<DaTarget>, JobValidationError> {
        validate_jobs(jobs)
    }

    fn job_fail(&self, message: &str, row: i32) -> Error {
        self.row_status(row, RowStatus::Fail);
        self.log("error", message);
        Error::invalid_input(message.to_string())
    }
}

// ── 端口包装 / 工具 ────────────────────────────────────────────────────────────

/// 在每次写之后插入固定延迟（兼容模式，`packet_delay_ms`）。
struct DelayedPort {
    inner: Box<dyn Port>,
    delay: Duration,
}

impl DelayedPort {
    fn new(inner: Box<dyn Port>, delay_ms: u64) -> Self {
        Self {
            inner,
            delay: Duration::from_millis(delay_ms),
        }
    }
}

impl Port for DelayedPort {
    fn is_open(&self) -> bool {
        self.inner.is_open()
    }
    fn last_error(&self) -> String {
        self.inner.last_error()
    }
    fn max_write_packet(&self) -> usize {
        self.inner.max_write_packet()
    }
    fn clear(&mut self) {
        self.inner.clear();
    }
    fn write_all(&mut self, buf: &[u8]) -> Result<()> {
        self.inner.write_all(buf)?;
        std::thread::sleep(self.delay);
        Ok(())
    }
    fn read_exact(&mut self, buf: &mut [u8]) -> Result<usize> {
        self.inner.read_exact(buf)
    }
    fn close(&mut self) {
        self.inner.close();
    }
    fn set_timeout(&mut self, timeout: Option<Duration>) -> Result<()> {
        self.inner.set_timeout(timeout)
    }
    fn get_connection_type(&self) -> ConnectionType {
        self.inner.get_connection_type()
    }
    fn get_port_name(&self) -> String {
        self.inner.get_port_name()
    }
}

/// 统计实际写入字节数的 Writer 包装。
struct CountingWriter<W: Write> {
    inner: W,
    written: u64,
}

impl<W: Write> CountingWriter<W> {
    fn new(inner: W) -> Self {
        Self { inner, written: 0 }
    }
    fn written(&self) -> u64 {
        self.written
    }
}

impl<W: Write> Write for CountingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.written += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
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
            if target.exists() {
                std::fs::remove_file(target).map_err(|e| {
                    Error::io(format!("无法覆盖已存在的目标文件 {}：{e}", target.display()))
                })?;
            }
            std::fs::rename(tmp, target).map_err(|e| {
                Error::io(format!(
                    "rename {} → {} 失败：{first} / {e}",
                    tmp.display(),
                    target.display()
                ))
            })
        }
    }
}

/// 校验作业列表：空列表 / region 无法映射 / 容量未对齐 / 溢出。
pub fn validate_jobs(jobs: &[MtkJob]) -> std::result::Result<Vec<DaTarget>, JobValidationError> {
    if jobs.is_empty() {
        return Err(JobValidationError {
            message: "作业列表为空".to_string(),
            row: -1,
        });
    }
    let mut targets = Vec::with_capacity(jobs.len());
    for job in jobs {
        let by_name = !job.partition.is_empty();
        let target = if by_name && job.region.is_empty() {
            DaTarget {
                storage: DaStorage::Emmc,
                part_type: 0,
                label: format!("by-name:{}", job.partition),
            }
        } else {
            region_to_target(&job.region, job.storage).ok_or_else(|| JobValidationError {
                message: format!("{}：无法把 region「{}」映射到 DA 目标", job.name, job.region),
                row: job.row,
            })?
        };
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
            partition: String::new(),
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
    fn validate_jobs_accepts_by_name_job_without_region() {
        let mut job = emmc_job(0);
        job.region = String::new();
        job.storage = StorageType::None;
        job.partition = "boot".to_string();
        let targets = validate_jobs(&[job]).unwrap();
        assert_eq!(targets[0].label, "by-name:boot");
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

    #[test]
    fn counting_writer_counts_bytes() {
        let mut out: Vec<u8> = Vec::new();
        let mut cw = CountingWriter::new(&mut out);
        cw.write_all(b"hello").unwrap();
        cw.write_all(b" world").unwrap();
        assert_eq!(cw.written(), 11);
        drop(cw);
        assert_eq!(out, b"hello world");
    }
}