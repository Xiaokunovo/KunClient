//! `da::xflash_flash` — XFlash V5 的读写擦与分区级操作。
//!
//! 协议行为参考 penumbra 1.1.0（`da/xflash/flash.rs`），独立实现，未拷贝其源码。
//! 所有命令的 56 字节参数布局一致：
//! `storage u32 LE | part_type u32 LE | addr u64 LE | size u64 LE | 32 字节 0`。

use std::io::{Read, Write};

use kun_core::{Error, ErrorKind, Result};

use crate::da::xflash::XFlash;
use crate::da::RebootMode;
use crate::port::check_cancel;
use crate::types::{DaTarget, XCmd, K_XFLASH_STATUS_COMPLETE};

/// 大块数据传输的单次读超时。
const DATA_TIMEOUT_MS: u64 = 60_000;

/// 构造 56 字节的 XFlash 地址参数。
pub fn flash_param(target: &DaTarget, addr: u64, size: u64) -> [u8; 56] {
    let mut param = [0u8; 56];
    param[0..4].copy_from_slice(&target.storage.value().to_le_bytes());
    param[4..8].copy_from_slice(&target.part_type.to_le_bytes());
    param[8..16].copy_from_slice(&addr.to_le_bytes());
    param[16..24].copy_from_slice(&size.to_le_bytes());
    param
}

fn le_u32(data: &[u8]) -> Result<u32> {
    if data.len() < 4 {
        return Err(Error::new(ErrorKind::Protocol, "XFlash 帧过短（不足 4 字节）"));
    }
    Ok(u32::from_le_bytes([data[0], data[1], data[2], data[3]]))
}

impl XFlash {
    /// 从设备读取 `size` 字节（调用方已发完命令并拿到数据流起点之后）。
    pub fn upload_data(&mut self, size: u64, writer: &mut dyn Write) -> Result<()> {
        self.emit_progress(0, size);
        let mut done = 0u64;
        loop {
            check_cancel(&self.cancel)?;
            let chunk = self.read_data_timeout(DATA_TIMEOUT_MS)?;
            if chunk.is_empty() {
                break;
            }
            writer
                .write_all(&chunk)
                .map_err(|e| Error::io(format!("写入本地文件失败：{e}")))?;
            done += chunk.len() as u64;
            // 每收到一块回 4 字节 0 作为 ACK（send_data 会顺带读一次状态）
            self.send(&[0u8; 4])?;
            self.emit_progress(done, size);
            if done >= size {
                break;
            }
        }
        if done < size {
            self.emit_log(
                "warning",
                format!("设备提前结束上传：期望 0x{size:X} 字节，实际收到 0x{done:X} 字节"),
            );
        }
        Ok(())
    }

    /// 把 `reader` 的 `size` 字节发给设备（不足部分补 0，保证写入长度与分区大小一致）。
    pub fn download_data(&mut self, size: u64, reader: &mut dyn Read) -> Result<()> {
        let chunk_size = self.write_packet_length().max(0x400) as usize;
        self.download_data_with(size, chunk_size, reader)
    }

    /// 与 [`Self::download_data`] 相同，但可指定块大小。
    pub fn download_data_with(&mut self, size: u64, chunk_size: usize, reader: &mut dyn Read) -> Result<()> {
        let chunk_size = chunk_size.max(0x200);
        let mut buf = vec![0u8; chunk_size];
        let mut done = 0u64;
        self.emit_progress(0, size);
        while done < size {
            check_cancel(&self.cancel)?;
            let remaining = size - done;
            let to_send = remaining.min(chunk_size as u64) as usize;
            buf[..to_send].fill(0);
            let n = read_up_to(reader, &mut buf[..to_send])?;
            let chunk = &buf[..to_send];
            // 每块数据包 = [u32 LE 0][u16 LE 累加和][数据]（三个 Flow 段，一次 send_data）
            let checksum = (chunk.iter().fold(0u32, |acc, &b| acc + b as u32) & 0xFFFF) as u16;
            self.send_data(&[&0u32.to_le_bytes(), &checksum.to_le_bytes(), chunk])?;
            done += to_send as u64;
            let _ = n;
            self.emit_progress(done, size);
        }
        self.status_ok()?;
        Ok(())
    }

    /// 进度报告循环：设备先发结束标记 `0x40040005`，否则再发一个百分比帧；
    /// 主机对百分比帧回 4 字节 0 的原始 ACK（**不走** `send_data`，设备不回状态）。
    pub fn progress_report(&mut self, size: u64) -> Result<()> {
        self.emit_progress(0, size);
        loop {
            check_cancel(&self.cancel)?;
            let status = self.read_data_timeout(DATA_TIMEOUT_MS)?;
            if status.len() >= 4 && le_u32(&status)? == K_XFLASH_STATUS_COMPLETE {
                self.emit_progress(size, size);
                break;
            }
            let percent_frame = self.read_data_timeout(DATA_TIMEOUT_MS)?;
            let percent = le_u32(&percent_frame)?.min(100);
            self.write_raw_flow(&[0u8; 4])?;
            let done = (percent as u64 * size) / 100;
            self.emit_progress(done, size);
        }
        Ok(())
    }

    /// `ReadData (0x010005)`：按物理地址读 `size` 字节到 `writer`。
    pub fn read_flash(
        &mut self,
        addr: u64,
        size: u64,
        target: &DaTarget,
        writer: &mut dyn Write,
    ) -> Result<()> {
        let param = flash_param(target, addr, size);
        self.send_cmd(XCmd::ReadData)?;
        self.send(&param)?;
        self.status_ok()?;
        self.upload_data(size, writer)
    }

    /// `WriteData (0x010004)`：按物理地址把 `reader` 的 `size` 字节写入设备。
    pub fn write_flash(
        &mut self,
        addr: u64,
        size: u64,
        target: &DaTarget,
        reader: &mut dyn Read,
    ) -> Result<()> {
        self.get_packet_length()?;
        let param = flash_param(target, addr, size);
        self.send_cmd(XCmd::WriteData)?;
        self.send(&param)?;
        self.download_data(size, reader)
    }

    /// 按物理地址擦除 `size` 字节：`StartDlInfo → Format → progress_report → EndDlInfo`。
    pub fn erase_flash(&mut self, addr: u64, size: u64, target: &DaTarget) -> Result<()> {
        let param = flash_param(target, addr, size);
        self.send_cmd(XCmd::DeviceCtrl)?;
        self.send_cmd(XCmd::StartDlInfo)?;
        self.status_ok()?;
        self.send_cmd(XCmd::Format)?;
        self.send(&param)?;
        self.progress_report(size)?;
        self.send_cmd(XCmd::DeviceCtrl)?;
        self.send_cmd(XCmd::EndDlInfo)?;
        self.status_ok()?;
        Ok(())
    }

    /// 按分区名下载：让 DA 自己按 GPT 定位分区，整分区写入 `size` 字节。
    pub fn download_partition(&mut self, part_name: &str, size: u64, reader: &mut dyn Read) -> Result<()> {
        self.send_cmd(XCmd::DeviceCtrl)?;
        self.send_cmd(XCmd::StartDlInfo)?;
        self.status_ok()?;
        self.get_packet_length()?;
        self.send_cmd(XCmd::Download)?;
        self.send_data(&[part_name.as_bytes(), &size.to_le_bytes()])?;
        self.download_data(size, reader)?;
        self.send_cmd(XCmd::DeviceCtrl)?;
        self.send_cmd(XCmd::EndDlInfo)?;
        self.status_ok()?;
        Ok(())
    }

    /// 按分区名回读：`Upload` 后设备回 u64 大小，再走 upload_data。返回实际字节数。
    pub fn upload_partition(&mut self, part_name: &str, writer: &mut dyn Write) -> Result<u64> {
        self.send_cmd(XCmd::Upload)?;
        self.send(part_name.as_bytes())?;
        let size_data = self.read_data()?;
        self.status_ok()?;
        if size_data.len() < 8 {
            return Err(Error::new(
                ErrorKind::Protocol,
                format!("Upload 分区 {part_name}：设备返回的大小字段过短（{} 字节）", size_data.len()),
            ));
        }
        let size = u64::from_le_bytes([
            size_data[0],
            size_data[1],
            size_data[2],
            size_data[3],
            size_data[4],
            size_data[5],
            size_data[6],
            size_data[7],
        ]);
        self.upload_data(size, writer)?;
        Ok(size)
    }

    /// 按分区名格式化（擦除）：`FormatPartition` 的分区名帧**不读状态**（设备不回），
    /// 直接进入进度报告。
    pub fn format_partition(&mut self, part_name: &str, part_size: u64) -> Result<()> {
        self.send_cmd(XCmd::DeviceCtrl)?;
        self.send_cmd(XCmd::StartDlInfo)?;
        self.status_ok()?;
        self.send_cmd(XCmd::FormatPartition)?;
        self.write_raw_flow(part_name.as_bytes())?;
        self.progress_report(part_size)?;
        self.send_cmd(XCmd::DeviceCtrl)?;
        self.send_cmd(XCmd::EndDlInfo)?;
        self.status_ok()?;
        Ok(())
    }

    /// 关机（`Shutdown` + 全 0 RebootParams）。
    pub fn shutdown_device(&mut self) -> Result<()> {
        self.send_cmd(XCmd::Shutdown)?;
        self.send(&crate::da::reboot_params(false, RebootMode::Normal))?;
        self.close();
        Ok(())
    }

    /// 重启（`Shutdown` + `is_dev_reboot=1`）。
    pub fn reboot_device(&mut self, mode: RebootMode) -> Result<()> {
        self.send_cmd(XCmd::Shutdown)?;
        self.send(&crate::da::reboot_params(true, mode))?;
        self.close();
        Ok(())
    }
}

/// 读满缓冲；EOF 时返回已读字节数（调用方负责补 0）。只处理短读，不要求一次读满。
fn read_up_to(reader: &mut dyn Read, buf: &mut [u8]) -> Result<usize> {
    let mut filled = 0usize;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(Error::io(format!("读取本地镜像失败：{e}"))),
        }
    }
    Ok(filled)
}

#[cfg(test)]
mod tests {
    use crate::da::xflash::test_support::RecordingPort;
    use super::*;
    use crate::da::xflash::{frame_bytes, status_frame, SYNC_SIGNAL};
    use crate::types::{DaStorage, XDataType};

    fn target_emmc_user() -> DaTarget {
        DaTarget {
            storage: DaStorage::Emmc,
            part_type: 8,
            label: "EMMC-USER".to_string(),
        }
    }

    fn ok() -> Vec<u8> {
        status_frame(0)
    }

    fn flow(payload: &[u8]) -> Vec<u8> {
        frame_bytes(XDataType::ProtocolFlow, payload)
    }

    #[test]
    fn flash_param_layout() {
        let p = flash_param(&target_emmc_user(), 0x1000, 0x2000);
        assert_eq!(p.len(), 56);
        assert_eq!(&p[0..4], &1u32.to_le_bytes()); // EMMC
        assert_eq!(&p[4..8], &8u32.to_le_bytes()); // USER
        assert_eq!(&p[8..16], &0x1000u64.to_le_bytes());
        assert_eq!(&p[16..24], &0x2000u64.to_le_bytes());
        assert!(p[24..].iter().all(|&b| b == 0));
    }

    #[test]
    fn read_flash_sequence_and_data() {
        // ReadData cmd→status；param→status；额外 status_ok；数据帧；ACK→status
        let mut rx = vec![];
        rx.extend(ok()); // send_cmd(ReadData)
        rx.extend(ok()); // send(param)
        rx.extend(ok()); // 额外 status_ok
        rx.extend(flow(&[0x11, 0x22, 0x33, 0x44]));
        rx.extend(ok()); // ACK 之后的状态
        let (port, tx) = RecordingPort::new(rx);
        let mut xf = XFlash::new(Box::new(port));
        let mut out = Vec::new();
        xf.read_flash(0x1000, 4, &target_emmc_user(), &mut out).unwrap();
        assert_eq!(out, vec![0x11, 0x22, 0x33, 0x44]);

        // TX: ReadData 命令帧 + param 帧（56 字节）+ ACK 帧（4 字节 0）
        let written = tx.lock().unwrap().clone();
        assert!(written.starts_with(&frame_bytes(XDataType::ProtocolFlow, &XCmd::ReadData.value().to_le_bytes())));
        assert!(written.ends_with(&frame_bytes(XDataType::ProtocolFlow, &[0, 0, 0, 0])));
    }

    #[test]
    fn write_flash_pads_last_chunk_and_sends_checksum() {
        // get_packet_length 的应答；然后 WriteData/param；一块数据；末尾额外 status_ok
        let mut rx = vec![];
        rx.extend(ok()); // DeviceCtrl
        rx.extend(ok()); // GetPacketLength cmd
        let mut pl = Vec::new();
        pl.extend_from_slice(&0x8000u32.to_le_bytes());
        pl.extend_from_slice(&0x10000u32.to_le_bytes());
        rx.extend(flow(&pl));
        rx.extend(ok()); // get_packet_length 末尾 status
        rx.extend(ok()); // send_cmd(WriteData)
        rx.extend(ok()); // send(param)
        rx.extend(ok()); // send_data(chunk) 末尾 status
        rx.extend(ok()); // download_data 末尾 status_ok

        let (port, tx) = RecordingPort::new(rx);
        let mut xf = XFlash::new(Box::new(port));
        let data = vec![0x01u8, 0x02, 0x03]; // 大小 4 → 补 1 个 0
        let mut reader = std::io::Cursor::new(data);
        xf.write_flash(0x2000, 4, &target_emmc_user(), &mut reader).unwrap();

        let written = tx.lock().unwrap().clone();
        // 找数据帧：帧头 len=4 + [0u32 LE]；帧头 len=2 + checksum；帧头 len=4 + 数据
        let expect_zero = frame_bytes(XDataType::ProtocolFlow, &0u32.to_le_bytes());
        let expect_data = frame_bytes(XDataType::ProtocolFlow, &[0x01, 0x02, 0x03, 0x00]);
        assert!(written.windows(expect_zero.len()).any(|w| w == expect_zero.as_slice()));
        assert!(written.windows(expect_data.len()).any(|w| w == expect_data.as_slice()));
        let checksum = (1u32 + 2 + 3) as u16;
        let expect_sum = frame_bytes(XDataType::ProtocolFlow, &checksum.to_le_bytes());
        assert!(written.windows(expect_sum.len()).any(|w| w == expect_sum.as_slice()));
    }

    #[test]
    fn erase_flash_runs_startdl_format_progress_enddl() {
        let mut rx = vec![];
        rx.extend(ok()); // DeviceCtrl
        rx.extend(ok()); // StartDlInfo
        rx.extend(ok()); // status_ok (StartDlInfo 之后)
        rx.extend(ok()); // Format cmd
        rx.extend(ok()); // send(param)
        rx.extend(flow(&0x40040005u32.to_le_bytes())); // 进度结束标记
        rx.extend(ok()); // DeviceCtrl
        rx.extend(ok()); // EndDlInfo
        rx.extend(ok()); // status_ok 末尾

        let (port, tx) = RecordingPort::new(rx);
        let mut xf = XFlash::new(Box::new(port));
        xf.erase_flash(0, 0x1000, &target_emmc_user()).unwrap();

        let written = tx.lock().unwrap().clone();
        let cmd = |c: XCmd| frame_bytes(XDataType::ProtocolFlow, &c.value().to_le_bytes());
        assert!(written.windows(cmd(XCmd::StartDlInfo).len()).any(|w| w == cmd(XCmd::StartDlInfo).as_slice()));
        assert!(written.windows(cmd(XCmd::Format).len()).any(|w| w == cmd(XCmd::Format).as_slice()));
        assert!(written.windows(cmd(XCmd::EndDlInfo).len()).any(|w| w == cmd(XCmd::EndDlInfo).as_slice()));
    }

    #[test]
    fn progress_report_acks_percent_frames_raw() {
        // 百分比帧 50 → 读两帧（status 帧[非结束]、百分比帧）→ 主机回原始 4 字节 0 → 结束标记
        let mut rx = vec![];
        rx.extend(flow(&0u32.to_le_bytes())); // 第一帧非 0x40040005
        rx.extend(flow(&50u32.to_le_bytes())); // 百分比 50
        rx.extend(flow(&0x40040005u32.to_le_bytes())); // 结束
        let (port, tx) = RecordingPort::new(rx);
        let mut xf = XFlash::new(Box::new(port));
        xf.progress_report(1000).unwrap();
        let written = tx.lock().unwrap().clone();
        // ACL 原始帧 = 头(4 字节 0) + 12 字节头，无状态读
        assert_eq!(written, frame_bytes(XDataType::ProtocolFlow, &[0, 0, 0, 0]));
    }

    #[test]
    fn download_partition_sequence() {
        let mut rx = vec![];
        rx.extend(ok()); // DeviceCtrl
        rx.extend(ok()); // StartDlInfo
        rx.extend(ok()); // status_ok
        rx.extend(ok()); // DeviceCtrl (get_packet_length)
        rx.extend(ok()); // GetPacketLength cmd
        let mut pl = Vec::new();
        pl.extend_from_slice(&0x8000u32.to_le_bytes());
        pl.extend_from_slice(&0x10000u32.to_le_bytes());
        rx.extend(flow(&pl));
        rx.extend(ok()); // get_packet_length 末尾 status
        rx.extend(ok()); // Download cmd
        rx.extend(ok()); // send_data([name,size]) 末尾 status
        rx.extend(ok()); // 数据块 send_data 末尾 status
        rx.extend(ok()); // download_data 末尾 status_ok
        rx.extend(ok()); // DeviceCtrl
        rx.extend(ok()); // EndDlInfo
        rx.extend(ok()); // 末尾 status_ok

        let (port, _tx) = RecordingPort::new(rx);
        let mut xf = XFlash::new(Box::new(port));
        let mut reader = std::io::Cursor::new(vec![0xAAu8; 4]);
        xf.download_partition("boot", 4, &mut reader).unwrap();
    }

    #[test]
    fn upload_partition_reads_size_then_streams() {
        let mut rx = vec![];
        rx.extend(ok()); // Upload cmd
        rx.extend(ok()); // send(name)
        rx.extend(flow(&4u64.to_le_bytes())); // size
        rx.extend(ok()); // status_ok
        rx.extend(flow(&[1, 2, 3, 4])); // data
        rx.extend(ok()); // ack 后状态
        let (port, tx) = RecordingPort::new(rx);
        let mut xf = XFlash::new(Box::new(port));
        let mut out = Vec::new();
        let size = xf.upload_partition("boot", &mut out).unwrap();
        assert_eq!(size, 4);
        assert_eq!(out, vec![1, 2, 3, 4]);
        let written = tx.lock().unwrap().clone();
        assert!(written.starts_with(&frame_bytes(XDataType::ProtocolFlow, &XCmd::Upload.value().to_le_bytes())));
        assert!(written.ends_with(&frame_bytes(XDataType::ProtocolFlow, &[0, 0, 0, 0])));
    }

    #[test]
    fn format_partition_writes_name_frame_without_status_read() {
        let mut rx = vec![];
        rx.extend(ok()); // DeviceCtrl
        rx.extend(ok()); // StartDlInfo
        rx.extend(ok()); // status_ok
        rx.extend(ok()); // FormatPartition cmd (send_cmd 读状态)
        rx.extend(flow(&0x40040005u32.to_le_bytes())); // progress 结束
        rx.extend(ok()); // DeviceCtrl
        rx.extend(ok()); // EndDlInfo
        rx.extend(ok()); // 末尾 status_ok
        let (port, tx) = RecordingPort::new(rx);
        let mut xf = XFlash::new(Box::new(port));
        xf.format_partition("userdata", 0x1000).unwrap();
        let written = tx.lock().unwrap().clone();
        let name_frame = flow(b"userdata");
        assert!(written.windows(name_frame.len()).any(|w| w == name_frame.as_slice()));
    }

    #[test]
    fn reboot_and_shutdown_send_reboot_params_and_close() {
        let mut rx = vec![];
        rx.extend(ok()); // Shutdown cmd
        rx.extend(ok()); // send(params)
        let (port, tx) = RecordingPort::new(rx);
        let mut xf = XFlash::new(Box::new(port));
        xf.reboot_device(RebootMode::Normal).unwrap();
        assert!(!xf.is_healthy());
        let written = tx.lock().unwrap().clone();
        let params = crate::da::reboot_params(true, RebootMode::Normal);
        assert!(written.ends_with(&frame_bytes(XDataType::ProtocolFlow, &params)));
    }

    #[test]
    fn status_may_also_accept_sync_signal() {
        // get_status 接受 SyncSignal
        let (port, _tx) = RecordingPort::new(status_frame(SYNC_SIGNAL));
        let mut xf = XFlash::new(Box::new(port));
        assert_eq!(xf.get_status().unwrap(), SYNC_SIGNAL);
    }
}