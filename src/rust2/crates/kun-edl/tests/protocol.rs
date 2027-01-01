//! 协议层集成测试 —— 内存脚本设备（`VecTransport`）回放 C++ 产品线的关键场景。
//! 覆盖：Sahara 传输保护 / Programmer 上传 / END_TRANSFER 状态；Firehose configure
//! payload 协商降档、RAW 写读、假擦除识别、Power 未确认语义。
//!
//! 注意：VecTransport 不模拟时序（timeout 参数被忽略），所以所有「等待 ACK」路径
//! 都在预置帧上立即返回；这正是把协议逻辑从串口时序里解耦出来的目的。

use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use kun_core::StorageType;
use kun_edl::firehose::{self, FirehoseClient};
use kun_edl::sahara::{SaharaClient, SaharaTransferGuard};
use kun_edl::transport::{Transport, VecTransport};
use kun_edl::Callbacks;
use kun_core::ErrorKind;

fn frame(inner: &str) -> Vec<u8> {
    format!("<?xml version=\"1.0\"?><data>{inner}</data>").into_bytes()
}

fn hello_packet(version: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(48);
    out.extend_from_slice(&1u32.to_le_bytes());      // SAHARA_HELLO
    out.extend_from_slice(&48u32.to_le_bytes());     // length
    out.extend_from_slice(&version.to_le_bytes());   // version @8
    out.extend_from_slice(&1u32.to_le_bytes());      // minimum_version
    out.extend_from_slice(&0u32.to_le_bytes());      // image_id? reserved
    out.extend_from_slice(&0u32.to_le_bytes());      // cmd_id reserved
    out.extend_from_slice(&[0u8; 24]);               // reserved dwords
    out
}

fn read_data_packet(offset: u32, length: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(20);
    out.extend_from_slice(&3u32.to_le_bytes());      // SAHARA_READ_DATA
    out.extend_from_slice(&20u32.to_le_bytes());     // length
    out.extend_from_slice(&0u32.to_le_bytes());      // reserved @8
    out.extend_from_slice(&offset.to_le_bytes());    // @12
    out.extend_from_slice(&length.to_le_bytes());    // @16
    out
}

fn end_transfer_packet(status: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(16);
    out.extend_from_slice(&4u32.to_le_bytes());      // SAHARA_END_TRANSFER
    out.extend_from_slice(&16u32.to_le_bytes());     // length
    out.extend_from_slice(&0u32.to_le_bytes());      // reserved @8
    out.extend_from_slice(&status.to_le_bytes());    // @12
    out
}

fn done_response_packet() -> Vec<u8> {
    let mut out = Vec::with_capacity(8);
    out.extend_from_slice(&6u32.to_le_bytes());      // SAHARA_DONE_RESPONSE
    out.extend_from_slice(&8u32.to_le_bytes());      // length
    out
}

fn temp_programmer(bytes: &[u8]) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let unique = SEQ.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "kun_test_programmer_{}_{}.bin",
        std::process::id(),
        unique
    ));
    let mut file = std::fs::File::create(&path).expect("创建临时 Programmer 失败");
    file.write_all(bytes).expect("写入临时 Programmer 失败");
    path
}

fn collecting() -> (Callbacks, Arc<Mutex<Vec<(u64, u64)>>>, Arc<Mutex<Vec<String>>>) {
    let progress = Arc::new(Mutex::new(Vec::new()));
    let logs = Arc::new(Mutex::new(Vec::new()));
    let progress_clone = Arc::clone(&progress);
    let logs_clone = Arc::clone(&logs);
    let callbacks = Callbacks::new()
        .with_progress(move |done, total| progress_clone.lock().unwrap().push((done, total)))
        .with_log(move |line| logs_clone.lock().unwrap().push(line.to_string()));
    (callbacks, progress, logs)
}

// ------------------------------------------------------------------ Sahara

#[test]
fn transfer_guard_allows_forward_progress() {
    let mut guard = SaharaTransferGuard::default();
    assert!(guard.accept(0, 100));
    assert!(guard.accept(100, 100));
    assert!(guard.accept(200, 100));
}

#[test]
fn transfer_guard_rejects_repeated_same_offset() {
    let mut guard = SaharaTransferGuard::default();
    assert!(guard.accept(0, 10));
    assert!(guard.accept(0, 10));
    assert!(guard.accept(0, 10));
    assert!(guard.accept(0, 10));
    assert!(!guard.accept(0, 10)); // 第 4 次重复同一 offset → 判死
}

#[test]
fn transfer_guard_rejects_excessive_backward() {
    let mut guard = SaharaTransferGuard::default();
    assert!(guard.accept(500, 100)); // max = 600
    assert!(guard.accept(0, 100));   // backward #1
    assert!(guard.accept(400, 100)); // backward #2
    assert!(guard.accept(300, 100)); // backward #3
    assert!(!guard.accept(200, 100)); // backward #4 → 判死
}

#[test]
fn transfer_guard_forward_progress_resets_counters() {
    let mut guard = SaharaTransferGuard::default();
    assert!(guard.accept(0, 100));
    assert!(guard.accept(100, 100)); // forward, 计数清零
    assert!(guard.accept(100, 100)); // same offset #1
    assert!(guard.accept(100, 100)); // same offset #2
    assert!(guard.accept(100, 100)); // same offset #3
    assert!(!guard.accept(100, 100)); // same offset #4 → 判死
}

#[test]
fn total_timeout_scales_with_size() {
    assert_eq!(SaharaTransferGuard::total_timeout_ms(0), 120_000);
    assert_eq!(SaharaTransferGuard::total_timeout_ms(100 * 1024 * 1024), 320_000);
    assert_eq!(SaharaTransferGuard::total_timeout_ms(u64::MAX / 2), 600_000);
}

#[test]
fn upload_programmer_happy_path() {
    let programmer_bytes = [0xDE, 0xAD, 0xBE, 0xEF, 0x42];
    let programmer = temp_programmer(&programmer_bytes);

    let mut rx = Vec::new();
    rx.extend_from_slice(&hello_packet(2));
    rx.extend_from_slice(&read_data_packet(0, programmer_bytes.len() as u32));
    rx.extend_from_slice(&end_transfer_packet(0));
    rx.extend_from_slice(&done_response_packet());

    let mut transport = VecTransport::new(&rx);
    let cancelled = AtomicBool::new(false);
    let (callbacks, progress, _logs) = collecting();

    let mut status = 1u32;
    let mut info = kun_core::DeviceInfo::default();
    {
        let mut client = SaharaClient::new(&mut transport, &cancelled, callbacks);
        client
            .upload_programmer(&programmer, &mut info, false, Some(&mut status))
            .expect("正常流程应成功");
    }

    assert_eq!(status, 0);
    let tx = transport.pushed();
    // Hello Response（mode=0：reserved dwords 全 0）
    assert!(tx.windows(4).any(|w| w == 2u32.to_le_bytes()));
    // Programmer 字节被原样回写
    assert!(tx.windows(programmer_bytes.len()).any(|w| w == programmer_bytes));
    // DONE 确认已发送
    assert!(tx.windows(8).any(|w| w == [5, 0, 0, 0, 8, 0, 0, 0]));
    // 进度最终到达文件大小
    let events = progress.lock().unwrap();
    assert_eq!(events.last(), Some(&(programmer_bytes.len() as u64, programmer_bytes.len() as u64)));

    let _ = std::fs::remove_file(&programmer);
}

#[test]
fn upload_programmer_end_transfer_failure_surfaces_status() {
    let programmer = temp_programmer(&[1, 2, 3, 4]);

    let mut rx = Vec::new();
    rx.extend_from_slice(&hello_packet(2));
    rx.extend_from_slice(&end_transfer_packet(0x21)); // HASH_TABLE_AUTH_FAILURE

    let mut transport = VecTransport::new(&rx);
    let cancelled = AtomicBool::new(false);
    let (callbacks, _, _) = collecting();

    let mut status = 0u32;
    let mut info = kun_core::DeviceInfo::default();
    let result = {
        let mut client = SaharaClient::new(&mut transport, &cancelled, callbacks);
        client.upload_programmer(&programmer, &mut info, false, Some(&mut status))
    };
    let err = result.expect_err("0x21 必须报错");
    assert!(err.to_string().contains("Programmer 传输失败"));
    assert!(err.to_string().contains("HASH_TABLE_AUTH_FAILURE"));
    assert_eq!(status, 0x21);

    let _ = std::fs::remove_file(&programmer);
}

#[test]
fn hello_resync_skips_leading_garbage() {
    let programmer_bytes = [7u8; 4];
    let programmer = temp_programmer(&programmer_bytes);

    let mut rx = vec![0xAA, 0x00, 0x13]; // 垃圾前导：触发重同步
    rx.extend_from_slice(&hello_packet(2));
    rx.extend_from_slice(&read_data_packet(0, 4));
    rx.extend_from_slice(&end_transfer_packet(0));
    rx.extend_from_slice(&done_response_packet());

    let mut transport = VecTransport::new(&rx);
    let cancelled = AtomicBool::new(false);
    let (callbacks, _, logs) = collecting();

    let mut info = kun_core::DeviceInfo::default();
    {
        let mut client = SaharaClient::new(&mut transport, &cancelled, callbacks);
        client
            .upload_programmer(&programmer, &mut info, false, None)
            .expect("重同步后应能走通");
    }
    assert!(logs.lock().unwrap().iter().any(|line| line.contains("重同步")));

    let _ = std::fs::remove_file(&programmer);
}

// ---------------------------------------------------------------- Firehose

#[test]
fn parse_response_reads_negotiated_payload() {
    let frame = frame(r#"<response value="ACK" rawmode="true" MaxPayloadSizeToTargetInBytes="8388608" />"#);
    let parsed = firehose::parse_response(&frame);
    assert!(parsed.ack);
    assert!(!parsed.nak);
    assert!(parsed.raw_mode);
    assert_eq!(parsed.negotiated_payload, 8_388_608);
}

#[test]
fn parse_supported_payload_case_insensitive() {
    let messages = vec![
        "some noise".to_string(),
        "MAXPAYLOADSIZETOTARGETINBYTESSUPPORTED = 2097152".to_string(),
    ];
    assert_eq!(firehose::parse_supported_payload(&messages), Some(2_097_152));
    assert_eq!(firehose::parse_supported_payload(&["nothing here".to_string()]), None);
}

#[test]
fn configure_downgrades_payload_on_nak() {
    let mut rx = Vec::new();
    rx.extend_from_slice(&frame(r#"<log value="MaxPayloadSizeToTargetInBytesSupported = 1048576" /><response value="NAK" />"#));
    rx.extend_from_slice(&frame(r#"<response value="ACK" MaxPayloadSizeToTargetInBytes="1048576" />"#));

    let mut transport = VecTransport::new(&rx);
    let cancelled = AtomicBool::new(false);
    let (callbacks, _, _) = collecting();
    let mut client = FirehoseClient::new(&mut transport, &cancelled, callbacks);
    client.configure(StorageType::Ufs).expect("降档后应成功");
    assert_eq!(client.maximum_payload(), 1_048_576);

    let tx = transport.pushed();
    let tx_text = String::from_utf8_lossy(tx);
    assert!(tx_text.contains("MaxPayloadSizeToTargetInBytes=\"8388608\"")); // 首次按 8 MiB 申请
    assert!(tx_text.contains("MaxPayloadSizeToTargetInBytes=\"1048576\"")); // 降档后重试
}

#[test]
fn configure_fails_after_two_naks() {
    let mut rx = Vec::new();
    rx.extend_from_slice(&frame(r#"<response value="NAK" />"#));
    rx.extend_from_slice(&frame(r#"<response value="NAK" />"#));

    let mut transport = VecTransport::new(&rx);
    let cancelled = AtomicBool::new(false);
    let (callbacks, _, _) = collecting();
    let mut client = FirehoseClient::new(&mut transport, &cancelled, callbacks);
    let err = client.configure(StorageType::Emmc).expect_err("两次 NAK 必须失败");
    assert!(err.to_string().contains("配置存储失败"));
}

#[test]
fn program_writes_raw_block_with_zero_padding() {
    let mut rx = Vec::new();
    rx.extend_from_slice(&frame(r#"<response value="ACK" rawmode="true" />"#)); // enter RAW
    rx.extend_from_slice(&frame(r#"<response value="ACK" />"#));                // programmed

    let mut transport = VecTransport::new(&rx);
    let cancelled = AtomicBool::new(false);
    let (callbacks, progress, _) = collecting();
    let mut client = FirehoseClient::new(&mut transport, &cancelled, callbacks);

    let image = [0xAAu8; 10];
    let mut input: &[u8] = &image;
    client
        .program(&mut input, image.len() as u64, 0, 10, 0, 4096, "", "")
        .expect("RAW 写应成功");

    let tx = transport.pushed();
    let tx_text = String::from_utf8_lossy(tx);
    assert!(tx_text.contains("<program"));
    assert!(tx_text.contains("num_partition_sectors=\"1\""));
    // 尾片补零：10 字节镜像 + 4096-10 个零字节
    let block_start = tx.len() - 4096;
    assert_eq!(&tx[block_start..block_start + 10], &image);
    assert!(tx[block_start + 10..].iter().all(|&b| b == 0));
    assert_eq!(progress.lock().unwrap().last(), Some(&(10, 10)));
}

#[test]
fn read_to_byte_array_returns_device_bytes() {
    let device_bytes = vec![0x5Au8; 512];
    let mut rx = Vec::new();
    rx.extend_from_slice(&frame(r#"<response value="ACK" rawmode="true" />"#));
    rx.extend_from_slice(&device_bytes);
    rx.extend_from_slice(&frame(r#"<response value="ACK" />"#));

    let mut transport = VecTransport::new(&rx);
    let cancelled = AtomicBool::new(false);
    let (callbacks, _, _) = collecting();
    let mut client = FirehoseClient::new(&mut transport, &cancelled, callbacks);
    let got = client
        .read_to_byte_array(0, 1, 0, 512, "", "")
        .expect("RAW 读应成功");
    assert_eq!(got, device_bytes);
}

/// 模拟真机串口：`fill_buffer` 的填充预算是 4 MiB，超过它的 read_exactly 永远超时。
/// 同时记录每次请求大小，用来断言 RAW 读已按 1 MiB 分片。
#[derive(Default)]
struct CappedTransport {
    rx: Vec<u8>,
    rx_pos: usize,
    read_sizes: Vec<usize>,
}

impl CappedTransport {
    fn new(rx: &[u8]) -> Self {
        Self { rx: rx.to_vec(), ..Default::default() }
    }
    fn available(&self) -> usize {
        self.rx.len().saturating_sub(self.rx_pos)
    }
}

impl Transport for CappedTransport {
    fn is_open(&self) -> bool { true }
    fn clear(&mut self) { self.rx_pos = self.rx.len(); }
    fn write_all(&mut self, _data: &[u8], _timeout_ms: u64) -> kun_core::Result<()> { Ok(()) }
    fn peek_exactly(&mut self, size: usize, _timeout_ms: u64) -> kun_core::Result<Vec<u8>> {
        if self.available() < size {
            return Err(kun_core::Error::timeout("等待设备数据超时"));
        }
        Ok(self.rx[self.rx_pos..self.rx_pos + size].to_vec())
    }
    fn read_exactly(&mut self, size: usize, _timeout_ms: u64) -> kun_core::Result<Vec<u8>> {
        if size > 4 * 1024 * 1024 {
            return Err(kun_core::Error::timeout(format!(
                "等待设备数据超时（需要 {size} 字节，缓冲区仅 4194304 字节）"
            )));
        }
        self.read_sizes.push(size);
        if self.available() < size {
            return Err(kun_core::Error::timeout("等待设备数据超时"));
        }
        let out = self.rx[self.rx_pos..self.rx_pos + size].to_vec();
        self.rx_pos += size;
        Ok(out)
    }
    fn read_until(&mut self, marker: &[u8], max_size: usize, _timeout_ms: u64) -> kun_core::Result<Vec<u8>> {
        let start = self.rx_pos;
        let buf = &self.rx[start..];
        let limit = buf.len().min(max_size);
        match buf[..limit].windows(marker.len()).position(|w| w == marker) {
            Some(index) => {
                let end = index + marker.len();
                self.rx_pos += end;
                Ok(buf[..end].to_vec())
            }
            None => Err(kun_core::Error::timeout("等待设备数据超时（未见帧结束标记）")),
        }
    }
    fn buffered_bytes(&self) -> usize { self.available() }
}

#[test]
fn raw_read_is_chunked_below_serial_fill_budget() {
    // 8 MiB 读取：旧代码按 maximum_payload=8 MiB 一次请求，真机上必然撞 4 MiB 预算超时；
    // 修复后必须拆成 8 个 1 MiB 请求。
    let device_bytes = vec![0x5Au8; 8 * 1024 * 1024];
    let mut rx = Vec::new();
    rx.extend_from_slice(&frame(r#"<response value="ACK" rawmode="true" />"#));
    rx.extend_from_slice(&device_bytes);
    rx.extend_from_slice(&frame(r#"<response value="ACK" />"#));

    let mut transport = CappedTransport::new(&rx);
    let cancelled = AtomicBool::new(false);
    let (callbacks, _, _) = collecting();
    let mut client = FirehoseClient::new(&mut transport, &cancelled, callbacks);
    let got = client
        .read_to_byte_array(0, 8 * 1024 * 1024 / 512, 0, 512, "", "")
        .expect("8 MiB RAW 读必须按 1 MiB 分片成功");
    assert_eq!(got, device_bytes);
    assert!(!transport.read_sizes.is_empty(), "必须真的发起过分片读");
    assert!(transport.read_sizes.iter().all(|&n| n <= firehose::READ_CHUNK_CAP as usize));
    assert!(transport.read_sizes.iter().all(|&n| n == 1024 * 1024));
}

#[test]
fn set_maximum_payload_ignores_invalid_values() {
    let mut transport = VecTransport::new(&[]);
    let cancelled = AtomicBool::new(false);
    let (callbacks, _, _) = collecting();
    let mut client = FirehoseClient::new(&mut transport, &cancelled, callbacks);
    assert_eq!(client.maximum_payload(), 8 * 1024 * 1024);
    client.set_maximum_payload(1024 * 1024);
    assert_eq!(client.maximum_payload(), 1024 * 1024);
    client.set_maximum_payload(1); // 低于 MIN_PAYLOAD，不能覆盖有效值
    assert_eq!(client.maximum_payload(), 1024 * 1024);
}

#[test]
fn erase_detects_fake_erase() {
    let sector = vec![0xABu8; 512]; // 非零数据 → 基线有效
    let mut rx = Vec::new();
    // 基线读（哨兵扇区）
    rx.extend_from_slice(&frame(r#"<response value="ACK" rawmode="true" />"#));
    rx.extend_from_slice(&sector);
    rx.extend_from_slice(&frame(r#"<response value="ACK" />"#));
    // erase 命令 ACK
    rx.extend_from_slice(&frame(r#"<response value="ACK" />"#));
    // 回读哨兵：数据原样 → 假擦除
    rx.extend_from_slice(&frame(r#"<response value="ACK" rawmode="true" />"#));
    rx.extend_from_slice(&sector);
    rx.extend_from_slice(&frame(r#"<response value="ACK" />"#));

    let mut transport = VecTransport::new(&rx);
    let cancelled = AtomicBool::new(false);
    let (callbacks, _, _) = collecting();
    let mut client = FirehoseClient::new(&mut transport, &cancelled, callbacks);
    client.set_erase_sentinel_wait_ms(80);
    let err = client
        .erase(0, 1, 0, 512, "", "")
        .expect_err("假擦除必须报错");
    assert!(err.to_string().contains("假擦除") || err.to_string().contains("数据完好") || err.to_string().contains("逐字节一致"));
}

#[test]
fn erase_verified_when_sentinels_cleared() {
    let before = vec![0xABu8; 512];
    let after = vec![0u8; 512];
    let mut rx = Vec::new();
    rx.extend_from_slice(&frame(r#"<response value="ACK" rawmode="true" />"#));
    rx.extend_from_slice(&before);
    rx.extend_from_slice(&frame(r#"<response value="ACK" />"#));
    rx.extend_from_slice(&frame(r#"<response value="ACK" />"#)); // erase ACK
    rx.extend_from_slice(&frame(r#"<response value="ACK" rawmode="true" />"#));
    rx.extend_from_slice(&after);
    rx.extend_from_slice(&frame(r#"<response value="ACK" />"#));

    let mut transport = VecTransport::new(&rx);
    let cancelled = AtomicBool::new(false);
    let (callbacks, _, _) = collecting();
    let mut client = FirehoseClient::new(&mut transport, &cancelled, callbacks);
    client.set_erase_sentinel_wait_ms(80);
    let outcome = client.erase(0, 1, 0, 512, "", "").expect("擦除应成功");
    assert_eq!(outcome, firehose::EraseOutcome::Verified);
}

#[test]
fn erase_unverifiable_when_baseline_is_all_zero() {
    // before 全零 → 哨兵无证明力 → Ok(Unverified)（不判假擦除、不报错）
    let zeros = vec![0u8; 512];
    let mut rx = Vec::new();
    rx.extend_from_slice(&frame(r#"<response value="ACK" rawmode="true" />"#));
    rx.extend_from_slice(&zeros);               // baseline（全零）
    rx.extend_from_slice(&frame(r#"<response value="ACK" />"#));
    rx.extend_from_slice(&frame(r#"<response value="ACK" />"#)); // erase ACK
    rx.extend_from_slice(&frame(r#"<response value="ACK" rawmode="true" />"#));
    rx.extend_from_slice(&zeros);               // 回读（全零）→ 无证明力
    rx.extend_from_slice(&frame(r#"<response value="ACK" />"#));

    let mut transport = VecTransport::new(&rx);
    let cancelled = AtomicBool::new(false);
    let (callbacks, _, _) = collecting();
    let mut client = FirehoseClient::new(&mut transport, &cancelled, callbacks);
    client.set_erase_sentinel_wait_ms(80);
    let outcome = client.erase(0, 1, 0, 512, "", "").expect("基线全零不得报错");
    assert_eq!(outcome, firehose::EraseOutcome::Unverified);
}

#[test]
fn reboot_unconfirmed_is_ok_not_error() {
    // 设备拆 USB 后 ACK 到不了主机 → Ok(false)，不视为失败（与 C++ fire-and-close 一致）
    let mut transport = VecTransport::new(&[]);
    let cancelled = AtomicBool::new(false);
    let (callbacks, _, _) = collecting();
    let mut client = FirehoseClient::new(&mut transport, &cancelled, callbacks);
    let acknowledged = client.reboot(false).expect("未确认不等于失败");
    assert!(!acknowledged);
}

#[test]
fn reboot_nak_is_error() {
    let mut transport = VecTransport::new(&frame(r#"<response value="NAK" />"#));
    let cancelled = AtomicBool::new(false);
    let (callbacks, _, _) = collecting();
    let mut client = FirehoseClient::new(&mut transport, &cancelled, callbacks);
    assert!(client.reboot(true).is_err());
}

// ── C++ EdlProtocolTest 对拍：同一语义的 Rust 侧回归 ──

#[test]
fn partial_erase_detected_by_mid_sentinel() {
    // before 全部非零且不同；after 只有 1/4 采样点（扇区 2）未变 → 必须判假擦除
    // 分片 8 512-字节扇区：哨兵组 [0, 2, 4, 6, 7]
    let mk = |byte: u8| vec![byte; 512];
    let mut rx = Vec::new();
    // 基线：5 个哨兵分别回读 0xA0..0xA4
    for byte in [0xA0u8, 0xA1, 0xA2, 0xA3, 0xA4] {
        rx.extend_from_slice(&frame(r#"<response value="ACK" rawmode="true" />"#));
        rx.extend_from_slice(&mk(byte));
        rx.extend_from_slice(&frame(r#"<response value="ACK" />"#));
    }
    // erase ACK
    rx.extend_from_slice(&frame(r#"<response value="ACK" />"#));
    // 回读：sector 0 变了（零）→ 1 次尝试即 Changed；
    // 未变的每个扇区 probe 会读 2 次（UNMAP 异步窗口），逐字节一致 → Unchanged
    for (index, byte) in [0xA0u8, 0xA1, 0xA2, 0xA3, 0xA4].iter().enumerate() {
        let same = mk(*byte);
        let after = if index == 0 { vec![0u8; 512] } else { same };
        let reads = if index == 0 { 1 } else { 2 };
        for _ in 0..reads {
            rx.extend_from_slice(&frame(r#"<response value="ACK" rawmode="true" />"#));
            rx.extend_from_slice(&after);
            rx.extend_from_slice(&frame(r#"<response value="ACK" />"#));
        }
    }

    let mut transport = VecTransport::new(&rx);
    let cancelled = AtomicBool::new(false);
    let (callbacks, _, _) = collecting();
    let mut client = FirehoseClient::new(&mut transport, &cancelled, callbacks);
    client.set_erase_sentinel_wait_ms(80);
    let err = client
        .erase(0, 8, 0, 512, "", "")
        .expect_err("中间哨兵未变必须判假擦除");
    assert!(err.to_string().contains("扇区 2") || err.to_string().contains("逐字节一致"));
}

#[test]
fn read_tolerates_stale_ack_without_rawmode() {
    // 迟到旧 ACK（无 rawmode）先到、真 rawmode ACK 后到 → 读取必须成功
    let device = vec![0x11u8; 512];
    let mut rx = Vec::new();
    rx.extend_from_slice(&frame(r#"<response value="ACK" />"#)); // 迟到的旧 ACK（无 rawmode）
    rx.extend_from_slice(&frame(r#"<response value="ACK" rawmode="true" />"#)); // 真 rawmode ACK
    rx.extend_from_slice(&device);
    rx.extend_from_slice(&frame(r#"<response value="ACK" />"#));

    let mut transport = VecTransport::new(&rx);
    let cancelled = AtomicBool::new(false);
    let (callbacks, _, _) = collecting();
    let mut client = FirehoseClient::new(&mut transport, &cancelled, callbacks);
    let got = client.read_to_byte_array(0, 1, 0, 512, "", "").expect("迟到 ACK 不得导致失败");
    assert_eq!(got, device);
}

#[test]
fn get_storage_info_parses_lun_sizes() {
    // storage_info 以 &quot; 转义嵌进 log 属性值（与真实 programmer 一致）
    let info = r#"{&quot;storage_info&quot;:{&quot;mem_type&quot;:&quot;UFS&quot;,&quot;total_blocks&quot;:65536,&quot;block_size&quot;:8192,&quot;lun_size&quot;:[536870912,25690112]}}"#;
    let mut rx = Vec::new();
    rx.extend_from_slice(&frame(&format!(r#"<log value="{info}" /><response value="ACK" />"#)));

    let mut transport = VecTransport::new(&rx);
    let cancelled = AtomicBool::new(false);
    let (callbacks, _, _) = collecting();
    let mut client = FirehoseClient::new(&mut transport, &cancelled, callbacks);
    let bytes = client.get_storage_info(0).expect("查询应成功");
    assert_eq!(bytes, 536_870_912);
    assert_eq!(client.detected_storage_type(), "UFS");
    assert_eq!(transport.clear_calls, 0);
}

#[test]
fn get_storage_info_clears_stale_frames_on_failure() {
    // 首次查询读不到（rx 耗尽）→ transport.clear() 丢迟到帧 → 重试仍失败 → Err
    let mut transport = VecTransport::new(&[]);
    let cancelled = AtomicBool::new(false);
    let (callbacks, _, _) = collecting();
    let mut client = FirehoseClient::new(&mut transport, &cancelled, callbacks);
    let err = client.get_storage_info(0).expect_err("耗尽 rx 必须失败");
    assert!(!err.message.is_empty());
    // transact 失败自身会 clear（两次尝试各一次），中间重试前再显式 clear 一次。
    assert_eq!(transport.clear_calls, 3, "失败路径必须丢迟到帧后再重试");
}

#[test]
fn flash_range_prechecks_reject_bad_input() {
    let mut transport = VecTransport::new(&[]);
    let cancelled = AtomicBool::new(false);
    let (callbacks, _, _) = collecting();
    let mut client = FirehoseClient::new(&mut transport, &cancelled, callbacks);
    // 读取 0 扇区
    assert!(client.read_to_byte_array(0, 0, 0, 512, "", "").is_err());
    // 读取超过内存上限
    assert!(client.read_to_byte_array(0, 2_000_000, 0, 512, "", "").is_err());
    // 起始扇区溢出
    assert!(client.read_to_byte_array(u64::MAX, 1, 0, 512, "", "").is_err());
    // 镜像大小超过最大扇区数
    let input = [0u8; 8192];
    let mut cursor: &[u8] = &input;
    assert!(client.program(&mut cursor, 8192, 0, 1, 0, 512, "", "").is_err());
}

#[test]
fn sliced_erase_verifies_every_slice() {
    // 2 GiB/片切片：sector_count = 4_194_305（slice1=4_194_304 扇区 + slice2=1 扇区）
    // 每片哨兵全部回读为零 → Verified
    let sector_size = 512u32;
    let total_sectors: u64 = 4_194_305;
    let slice_sectors: u64 = (2u64 << 30) / sector_size as u64; // 4_194_304
    let nonzero = vec![0xCDu8; 512];
    let zeros = vec![0u8; 512];

    let mut rx = Vec::new();
    let slice_sector_lists = [
        vec![0u64, slice_sectors / 4, slice_sectors / 2, slice_sectors * 3 / 4, slice_sectors - 1],
        vec![total_sectors - 1],
    ];
    for slice_sentinels in &slice_sector_lists {
        // 基线：全部非零
        for _ in slice_sentinels {
            rx.extend_from_slice(&frame(r#"<response value="ACK" rawmode="true" />"#));
            rx.extend_from_slice(&nonzero);
            rx.extend_from_slice(&frame(r#"<response value="ACK" />"#));
        }
        // erase ACK
        rx.extend_from_slice(&frame(r#"<response value="ACK" />"#));
        // 回读：全部为零
        for _ in slice_sentinels {
            rx.extend_from_slice(&frame(r#"<response value="ACK" rawmode="true" />"#));
            rx.extend_from_slice(&zeros);
            rx.extend_from_slice(&frame(r#"<response value="ACK" />"#));
        }
    }

    let mut transport = VecTransport::new(&rx);
    let cancelled = AtomicBool::new(false);
    let (callbacks, progress, _) = collecting();
    let mut client = FirehoseClient::new(&mut transport, &cancelled, callbacks);
    client.set_erase_sentinel_wait_ms(80);
    let outcome = client
        .erase(0, total_sectors, 0, sector_size, "", "")
        .expect("切片擦除应成功");
    assert_eq!(outcome, firehose::EraseOutcome::Verified);
    let events = progress.lock().unwrap();
    assert!(events.len() >= 2, "两个分片都应该上报进度");
}

#[test]
fn ping_ok() {
    let mut transport = VecTransport::new(&frame(r#"<response value="ACK" />"#));
    let cancelled = AtomicBool::new(false);
    let (callbacks, _, _) = collecting();
    let mut client = FirehoseClient::new(&mut transport, &cancelled, callbacks);
    client.ping(1000).expect("ping 应成功");
}

/// 与 C++ `transact` 一致：读失败必须清掉串口残留，否则迟到的帧会污染下一条命令。
#[test]
fn failed_transaction_clears_stale_input() {
    let mut transport = VecTransport::new(&[]);
    let cancelled = AtomicBool::new(false);
    let (callbacks, _, _) = collecting();
    let mut client = FirehoseClient::new(&mut transport, &cancelled, callbacks);
    client.ping(50).expect_err("没有响应必须失败");
    assert_eq!(transport.clear_calls, 1, "读失败后必须 clear 残留帧");
}

/// 模拟「programmer 还没启动完」：前 N 次 NOP 不应答，之后才回 ACK。
struct ReadyAfterTransport {
    fail_pings: usize,
    pings: usize,
    pending: Vec<u8>,
    tx: Vec<u8>,
}

impl ReadyAfterTransport {
    fn new(fail_pings: usize) -> Self {
        Self { fail_pings, pings: 0, pending: Vec::new(), tx: Vec::new() }
    }
    fn pushed(&self) -> &[u8] {
        &self.tx
    }
}

impl Transport for ReadyAfterTransport {
    fn is_open(&self) -> bool { true }
    fn clear(&mut self) { self.pending.clear(); }
    fn write_all(&mut self, data: &[u8], _timeout_ms: u64) -> kun_core::Result<()> {
        self.tx.extend_from_slice(data);
        if data.windows(5).any(|w| w == b"<nop ") {
            self.pings += 1;
            if self.pings > self.fail_pings {
                self.pending = frame(r#"<response value="ACK" />"#);
            }
        }
        Ok(())
    }
    fn peek_exactly(&mut self, _size: usize, _timeout_ms: u64) -> kun_core::Result<Vec<u8>> {
        Err(kun_core::Error::timeout("等待设备数据超时"))
    }
    fn read_exactly(&mut self, _size: usize, _timeout_ms: u64) -> kun_core::Result<Vec<u8>> {
        Err(kun_core::Error::timeout("等待设备数据超时"))
    }
    fn read_until(&mut self, _marker: &[u8], _max_size: usize, _timeout_ms: u64) -> kun_core::Result<Vec<u8>> {
        if self.pending.is_empty() {
            Err(kun_core::Error::timeout("等待设备数据超时（未见帧结束标记）"))
        } else {
            Ok(std::mem::take(&mut self.pending))
        }
    }
    fn buffered_bytes(&self) -> usize { self.pending.len() }
}

#[test]
fn wait_until_ready_retries_nop_until_device_answers() {
    let mut transport = ReadyAfterTransport::new(2);
    let cancelled = AtomicBool::new(false);
    let (callbacks, _, logs) = collecting();
    {
        let mut client = FirehoseClient::new(&mut transport, &cancelled, callbacks);
        client
            .wait_until_ready(&[10, 10, 10, 10])
            .expect("第 3 次 NOP 应成功");
    }
    assert_eq!(transport.pings, 3, "前两次超时后必须继续探测");
    assert!(transport.pushed().windows(5).any(|w| w == b"<nop "));
    let logs = logs.lock().unwrap();
    assert!(
        logs.iter().any(|line| line.contains("Firehose 已就绪（第 3 次 NOP")),
        "应记录就绪探测成功的档位：{logs:?}"
    );
}

#[test]
fn wait_until_ready_fails_with_clear_message_when_never_answers() {
    let mut transport = ReadyAfterTransport::new(usize::MAX);
    let cancelled = AtomicBool::new(false);
    let (callbacks, _, _) = collecting();
    let mut client = FirehoseClient::new(&mut transport, &cancelled, callbacks);
    let err = client
        .wait_until_ready(&[10, 10, 10])
        .expect_err("设备始终不应答必须失败");
    assert_eq!(err.kind, ErrorKind::Timeout);
    assert!(err.to_string().contains("Firehose 启动检查失败"), "{err}");
    assert_eq!(transport.pings, 3);
}

#[test]
fn initialize_oplus_vip_missing_digest_fails() {
    let mut transport = VecTransport::new(&[]);
    let cancelled = AtomicBool::new(false);
    let (callbacks, _, _) = collecting();
    let mut client = FirehoseClient::new(&mut transport, &cancelled, callbacks);
    let err = client
        .initialize_oplus_vip("Z:/nonexistent/digest.bin", "signature.bin", StorageType::Ufs)
        .expect_err("Digest 不存在必须失败");
    assert_eq!(err.kind, ErrorKind::Io);
}

#[test]
fn initialize_oplus_vip_happy_path() {
    // Digest 内容无关（解析失败=空表也没关系），签名文件存在即可
    let digest = temp_programmer(&[0u8; 64]);
    let signature = temp_programmer(&[0xAB; 32]);

    let mut rx = Vec::new();
    // 1) Programmer 请求 Digest：显式容量请求（"receiving the partition info of size N"）
    rx.extend_from_slice(&frame(r#"<log value="receiving the partition info of size 36864" />"#));
    // 2) Digest 发完后的 partition_result：匹配 partition_num/partition_info_size 行即接受
    rx.extend_from_slice(&frame(r#"<log value="partition_num = 2, partition_info_size = 28500" />"#));
    // 3) Verify
    rx.extend_from_slice(&frame(r#"<response value="ACK" />"#));
    // 4) Sign
    rx.extend_from_slice(&frame(r#"<response value="ACK" />"#));
    // 5) SHA-256 Init
    rx.extend_from_slice(&frame(r#"<response value="ACK" />"#));
    // 6) VIP Configure
    rx.extend_from_slice(&frame(r#"<response value="ACK" MaxPayloadSizeToTargetInBytes="1048576" />"#));

    let mut transport = VecTransport::new(&rx);
    let cancelled = AtomicBool::new(false);
    let (callbacks, _, _) = collecting();
    let mut client = FirehoseClient::new(&mut transport, &cancelled, callbacks);
    client
        .initialize_oplus_vip(
            digest.to_str().unwrap(),
            signature.to_str().unwrap(),
            StorageType::Ufs,
        )
        .expect("VIP 初始化应成功");
    assert!(client.oplus_vip());
    assert_eq!(client.maximum_payload(), 1_048_576);

    let tx = String::from_utf8_lossy(transport.pushed()).into_owned();
    assert!(tx.contains("<verify value=\"ping\" EnableVip=\"1\"/>"));
    assert!(tx.contains("<sha256init Verbose=\"1\"/>"));
    assert!(tx.contains("MaxDigestTableSizeInBytes=\"8192\""));

    let _ = std::fs::remove_file(&digest);
    let _ = std::fs::remove_file(&signature);
}

#[test]
fn vip_read_falls_back_to_next_identity() {
    let digest = temp_programmer(&[0u8; 8]);
    // 第一个身份（BackupGPT）被 NAK；第二个身份（boot/gpt_backup0.bin）放行
    let device_bytes = vec![0x7Eu8; 512];
    let mut rx = Vec::new();
    rx.extend_from_slice(&frame(r#"<response value="NAK" />"#));
    rx.extend_from_slice(&frame(r#"<response value="ACK" rawmode="true" />"#));
    rx.extend_from_slice(&device_bytes);
    rx.extend_from_slice(&frame(r#"<response value="ACK" />"#));

    let mut transport = VecTransport::new(&rx);
    let cancelled = AtomicBool::new(false);
    let (callbacks, _, _) = collecting();
    let mut client = FirehoseClient::new(&mut transport, &cancelled, callbacks);
    client.resume_oplus_vip(digest.to_str().unwrap());

    let got = client
        .read_to_byte_array(0, 1, 0, 512, "boot", "boot.img")
        .expect("身份回退后应能读到数据");
    assert_eq!(got, device_bytes);

    let tx = String::from_utf8_lossy(transport.pushed()).into_owned();
    assert!(tx.contains("gpt_backup0.bin"));
    let _ = std::fs::remove_file(&digest);
}

#[test]
fn upload_firmware_images_serves_requested_image_ids() {
    // 9008devprg 形态：设备按 image_id 逐个请求，不是只发一个 programmer。
    let img_a = [0xAAu8; 16];
    let img_b = [0xBBu8; 24];
    let a = temp_programmer(&img_a);
    let b = temp_programmer(&img_b);

    let read_data_for = |image_id: u32, length: u32| {
        let mut packet = Vec::with_capacity(20);
        packet.extend_from_slice(&3u32.to_le_bytes());   // READ_DATA
        packet.extend_from_slice(&20u32.to_le_bytes());  // length
        packet.extend_from_slice(&image_id.to_le_bytes());
        packet.extend_from_slice(&0u32.to_le_bytes());   // offset
        packet.extend_from_slice(&length.to_le_bytes());
        packet
    };

    let mut rx = hello_packet(2);
    rx.extend_from_slice(&read_data_for(36, img_a.len() as u32));
    rx.extend_from_slice(&read_data_for(13, img_b.len() as u32));
    rx.extend_from_slice(&end_transfer_packet(0));
    rx.extend_from_slice(&done_response_packet());

    let mut transport = VecTransport::new(&rx);
    let cancelled = AtomicBool::new(false);
    let (callbacks, progress, _) = collecting();
    let mut device_info = kun_core::DeviceInfo::default();
    let images: Vec<(u32, &std::path::Path)> = vec![(36, a.as_path()), (13, b.as_path())];
    {
        let mut client = SaharaClient::new(&mut transport, &cancelled, callbacks);
        client
            .upload_firmware_images(&images, &mut device_info, false, 13)
            .expect("多镜像上传应成功");
    }

    let tx = transport.pushed();
    assert!(tx.windows(img_a.len()).any(|w| w == img_a), "应回发 image 36");
    assert!(tx.windows(img_b.len()).any(|w| w == img_b), "应回发 image 13");
    assert_eq!(progress.lock().unwrap().last().map(|p| p.0), Some(40));

    let _ = std::fs::remove_file(&a);
    let _ = std::fs::remove_file(&b);
}

/// 1.0.0 beta 真机日志形态：设备只请求了 image 59（sequencer_ram）就 END_TRANSFER，
/// 从未请求 programmer（13）。传输按协议算成功，但必须留下可定位的日志，提醒核对清单。
#[test]
fn upload_firmware_images_warns_when_programmer_never_served() {
    let sequencer = [0x59u8; 32];
    let path = temp_programmer(&sequencer);

    let mut read_data = Vec::with_capacity(20);
    read_data.extend_from_slice(&3u32.to_le_bytes()); // READ_DATA
    read_data.extend_from_slice(&20u32.to_le_bytes());
    read_data.extend_from_slice(&59u32.to_le_bytes());
    read_data.extend_from_slice(&0u32.to_le_bytes());
    read_data.extend_from_slice(&(sequencer.len() as u32).to_le_bytes());

    let mut rx = hello_packet(2);
    rx.extend_from_slice(&read_data);
    rx.extend_from_slice(&end_transfer_packet(0));
    rx.extend_from_slice(&done_response_packet());

    let mut transport = VecTransport::new(&rx);
    let cancelled = AtomicBool::new(false);
    let (callbacks, _, logs) = collecting();
    let mut device_info = kun_core::DeviceInfo::default();
    let images: Vec<(u32, &std::path::Path)> = vec![(59, path.as_path())];
    {
        let mut client = SaharaClient::new(&mut transport, &cancelled, callbacks);
        client
            .upload_firmware_images(&images, &mut device_info, false, 13)
            .expect("只请求 sequencer 的传输本身仍应按协议成功");
    }

    let logs = logs.lock().unwrap();
    assert!(
        logs.iter().any(|line| line.contains("从未请求引导镜像 13")),
        "programmer 未被请求时必须留下诊断日志：{logs:?}"
    );
    let _ = std::fs::remove_file(&path);
}

/// 1.0.0 beta 真机日志的**真实**形态：9008devprg 是两阶段引导。
///
/// 第 1 阶段设备只请求 sequencer_ram（59）→ END_TRANSFER → DONE_RESPONSE；
/// 随后设备在 RAM 里执行它、重新发 Hello，第 2 阶段才请求 programmer（13）。
/// 旧实现第 1 阶段结束就 `return Ok(())`，上层拿失效句柄发 `<configure>`，
/// 于是「Sahara 多镜像传输完成」之后必然「等待 Firehose ACK 超时」。
#[test]
fn upload_firmware_images_continues_into_second_stage() {
    let sequencer = [0x59u8; 32];
    let programmer = [0x13u8; 48];
    let seq_path = temp_programmer(&sequencer);
    let prog_path = temp_programmer(&programmer);

    let read_data_for = |image_id: u32, length: u32| {
        let mut packet = Vec::with_capacity(20);
        packet.extend_from_slice(&3u32.to_le_bytes()); // READ_DATA
        packet.extend_from_slice(&20u32.to_le_bytes());
        packet.extend_from_slice(&image_id.to_le_bytes());
        packet.extend_from_slice(&0u32.to_le_bytes());
        packet.extend_from_slice(&length.to_le_bytes());
        packet
    };

    let mut rx = hello_packet(2);
    // 第 1 阶段：只要 sequencer，然后结束
    rx.extend_from_slice(&read_data_for(59, sequencer.len() as u32));
    rx.extend_from_slice(&end_transfer_packet(0));
    rx.extend_from_slice(&done_response_packet());
    // 第 2 阶段：设备执行完前置镜像，重新 Hello 并要 programmer
    rx.extend_from_slice(&hello_packet(3));
    rx.extend_from_slice(&read_data_for(13, programmer.len() as u32));
    rx.extend_from_slice(&end_transfer_packet(0));
    rx.extend_from_slice(&done_response_packet());

    let mut transport = VecTransport::new(&rx);
    let cancelled = AtomicBool::new(false);
    let (callbacks, _, logs) = collecting();
    let mut device_info = kun_core::DeviceInfo::default();
    let images: Vec<(u32, &std::path::Path)> =
        vec![(59, seq_path.as_path()), (13, prog_path.as_path())];
    {
        let mut client = SaharaClient::new(&mut transport, &cancelled, callbacks);
        client
            .upload_firmware_images(&images, &mut device_info, false, 13)
            .expect("两阶段引导应一路传完 programmer");
    }

    let tx = transport.pushed();
    assert!(
        tx.windows(programmer.len()).any(|w| w == programmer),
        "第 2 阶段必须真的把 programmer 发出去（否则上层 configure 必然超时）"
    );
    assert!(
        tx.windows(sequencer.len()).any(|w| w == sequencer),
        "第 1 阶段的 sequencer 也必须发出"
    );
    let logs = logs.lock().unwrap();
    assert!(
        logs.iter().any(|line| line.contains("第 2 阶段")),
        "进入第 2 阶段要留下可定位的日志：{logs:?}"
    );

    let _ = std::fs::remove_file(&seq_path);
    let _ = std::fs::remove_file(&prog_path);
}
