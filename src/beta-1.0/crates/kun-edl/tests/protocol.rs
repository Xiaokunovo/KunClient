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

/// 经典 8 字节 DONE_RESPONSE（无 status 字段）：按传输完成处理。
fn done_response_packet() -> Vec<u8> {
    let mut out = Vec::with_capacity(8);
    out.extend_from_slice(&6u32.to_le_bytes());      // SAHARA_DONE_RESPONSE
    out.extend_from_slice(&8u32.to_le_bytes());      // length
    out
}

/// Sahara v3 多镜像的 12 字节 DONE_RESPONSE：offset 8 带 status（0=还有镜像待发送，1=全部完成）。
fn done_response_packet_status(status: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(12);
    out.extend_from_slice(&6u32.to_le_bytes());      // SAHARA_DONE_RESPONSE
    out.extend_from_slice(&12u32.to_le_bytes());     // length
    out.extend_from_slice(&status.to_le_bytes());    // status @8
    out
}

fn read_data_packet_for(image_id: u32, length: u32) -> Vec<u8> {
    let mut packet = Vec::with_capacity(20);
    packet.extend_from_slice(&3u32.to_le_bytes());   // SAHARA_READ_DATA
    packet.extend_from_slice(&20u32.to_le_bytes());  // length
    packet.extend_from_slice(&image_id.to_le_bytes());
    packet.extend_from_slice(&0u32.to_le_bytes());   // offset
    packet.extend_from_slice(&length.to_le_bytes());
    packet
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

// ------------------------------------------------------------------ 小米签名

/// 内置/自定义小米签名都不能先发 `<sig TargetName="req"/>`：
/// 855 等老加载器不认这一步；应直接发带 `<?xml?><data>` 包装的 `sig` 前导，
/// 等 ACK（不要求 ACK 带 rawmode）后再发 256 字节签名。
#[test]
fn xiaomi_signature_skips_req_and_authenticates_raw() {
    let mut rx = frame(r#"<response value="ACK" />"#);
    rx.extend_from_slice(&frame(
        r#"<log value="Authentication successful" /><response value="ACK" />"#,
    ));
    let mut transport = VecTransport::new(&rx);
    let cancelled = AtomicBool::new(false);
    let signature = vec![0x5Au8; 256];
    {
        let mut client = FirehoseClient::new(&mut transport, &cancelled, Callbacks::new());
        assert!(
            client.authenticate_xiaomi_signature(&signature).expect("签名流程不应报错"),
            "普通 ACK + 最终 ACK 应视为认证通过"
        );
    }
    let tx = transport.pushed();
    let head = String::from_utf8_lossy(&tx[..tx.len() - signature.len()]).to_string();
    assert!(
        head.contains("<?xml") && head.contains("<data>") && head.contains("</data>"),
        "sig 前导必须包在完整 XML 文档里：{head}"
    );
    assert!(
        head.contains(r#"<sig TargetName="sig" size_in_bytes="256" verbose="1" />"#),
        "应直接发送 sig 前导：{head}"
    );
    assert!(
        !head.contains(r#"TargetName="req""#),
        "不能先发 req（855 老加载器不支持/不应答）：{head}"
    );
    assert!(tx.ends_with(&signature), "RAW 阶段应紧随 256 字节签名");
}

/// 参考工具（Shawu Tool）在响应文本含 `EDL Authenticated` 时，即使响应帧是
/// NAK 也按认证成功处理；设备返回 `Authenticated==, TRUE` 同理。
#[test]
fn xiaomi_signature_accepts_authenticated_text_on_nak() {
    let mut rx = frame(r#"<response value="ACK" />"#);
    rx.extend_from_slice(&frame(
        r#"<log value="Authenticated==, TRUE" /><response value="NAK" />"#,
    ));
    let mut transport = VecTransport::new(&rx);
    let cancelled = AtomicBool::new(false);
    let signature = vec![0x5Au8; 256];
    let mut client = FirehoseClient::new(&mut transport, &cancelled, Callbacks::new());
    assert!(
        client.authenticate_xiaomi_signature(&signature).expect("签名流程不应报错"),
        "NAK 里带 Authenticated==, TRUE 应按认证通过处理"
    );
}

/// 内置签名要**逐个试完**：第 1 个没应答（超时）不放弃，继续试剩下的 ——
/// 不同年代的 loader 校验的公钥不同，只试第一个会让 855 等机型永远认证不过。
/// 同时错误不能向上抛：外层会把传输错误当成「引导后重新枚举」而重连重来。
#[test]
fn builtin_signature_tries_all_candidates_without_propagating_transport_errors() {
    // 空 rx：`<sig .../>` 前导收不到任何帧，VecTransport 立即报超时。
    let mut transport = VecTransport::new(&[]);
    let cancelled = AtomicBool::new(false);
    let (callbacks, _, logs) = collecting();
    let ok = {
        let mut client = FirehoseClient::new(&mut transport, &cancelled, callbacks);
        client
            .authenticate_xiaomi_builtin()
            .expect("内置签名失败不应向上抛传输错误")
    };
    assert!(!ok, "收不到响应时应返回未通过");
    let tx = String::from_utf8_lossy(transport.pushed()).to_string();
    assert!(!tx.contains(r#"TargetName="req""#), "不能发送 req：{tx}");
    assert_eq!(
        tx.matches(r#"TargetName="sig""#).count(),
        kun_edl::xiaomi_sig::BUILTIN_SIGNATURES.len(),
        "5 个候选签名都要真的发出去（认证门只接受 nop/sig，重复尝试是安全的）：{tx}"
    );
    let logs = logs.lock().unwrap();
    assert!(
        logs.iter().any(|l| l.contains("全部未通过")),
        "应有「全部未通过」收尾日志：{:?}",
        logs.iter().take(10).cloned().collect::<Vec<_>>()
    );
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
fn transfer_guard_allows_out_of_order_and_repeated_reads() {
    // 欧加 VIP 的 .melf 是多 ELF 容器，BootROM 会乱序/回头重读（如跳到尾部读哈希条目
    // 再回到前面的段）：真机 19.13/19.16 在 offset=186488 处连续回读被旧保护误杀。
    let mut guard = SaharaTransferGuard::for_image(1_600_000);
    assert!(guard.accept(0, 100));
    assert!(guard.accept(100, 100));
    assert!(guard.accept(186_000, 200));        // 跳到尾部
    assert!(guard.accept(186_000, 200));        // 同一 offset 连续重复多次也不应被杀
    assert!(guard.accept(186_000, 200));
    assert!(guard.accept(186_000, 200));
    assert!(guard.accept(186_000, 200));
    assert!(guard.accept(186_000, 200));
    assert!(guard.accept(0, 100));              // 回头重读
    assert!(guard.accept(50, 100));             // 落在已读区间内
}

#[test]
fn transfer_guard_stops_runaway_requests() {
    // 只防无限索要：请求数或累计字节超出预算才中止。
    let mut guard = SaharaTransferGuard::with_limits(3, 100);
    assert!(guard.accept(0, 50));
    assert!(guard.accept(0, 50));               // 累计 100，恰好到预算上限
    assert!(!guard.accept(0, 50));              // 累计 150 > 100 → 超预算
    let mut guard = SaharaTransferGuard::with_limits(2, u64::MAX);
    assert!(guard.accept(0, 1));
    assert!(guard.accept(0, 1));
    assert!(!guard.accept(0, 1));               // 第 3 次超过请求数上限
}

#[test]
fn transfer_guard_budget_scales_with_image_size() {
    let small = SaharaTransferGuard::for_image(1024);
    assert!(small.max_bytes() >= SaharaTransferGuard::MIN_BUDGET_BYTES);
    let big = SaharaTransferGuard::for_image(100 * 1024 * 1024);
    assert_eq!(big.max_bytes(), 100 * 1024 * 1024 * SaharaTransferGuard::BUDGET_FACTOR);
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
fn upload_programmer_accepts_out_of_order_reads_like_oplus_vip() {
    // 回归 beta-19.13/19.16 真机失败：欧加 8Gen3 VIP 的 .melf 多 ELF 容器会被 BootROM
    // 乱序/回头重读（offset=186488 处连续回读被旧流保护判死），官方 QSaharaServer 不做顺序限制。
    let programmer_bytes: Vec<u8> = (0..64u8).collect();
    let programmer = temp_programmer(&programmer_bytes);

    let mut rx = Vec::new();
    rx.extend_from_slice(&hello_packet(3));
    rx.extend_from_slice(&read_data_packet(0, 20));   // 顺序读
    rx.extend_from_slice(&read_data_packet(20, 20));  // 顺序读
    rx.extend_from_slice(&read_data_packet(8, 16));   // 回头重读（旧保护记倒退 #1）
    rx.extend_from_slice(&read_data_packet(8, 16));   // 同一 offset 重复（旧保护记重复）
    rx.extend_from_slice(&read_data_packet(8, 16));
    rx.extend_from_slice(&read_data_packet(8, 16));
    rx.extend_from_slice(&read_data_packet(0, 16));   // 再回到文件头（旧保护记倒退 #4 → 判死）
    rx.extend_from_slice(&read_data_packet(40, 24));  // 跳回尾部
    rx.extend_from_slice(&end_transfer_packet(0));
    rx.extend_from_slice(&done_response_packet());

    let mut transport = VecTransport::new(&rx);
    let cancelled = AtomicBool::new(false);
    let (callbacks, progress, logs) = collecting();

    let mut status = 1u32;
    let mut info = kun_core::DeviceInfo::default();
    {
        let mut client = SaharaClient::new(&mut transport, &cancelled, callbacks);
        client
            .upload_programmer(&programmer, &mut info, false, Some(&mut status))
            .expect("乱序/回头重读必须被正常回发，不能再被流保护误杀");
    }

    assert_eq!(status, 0);
    let tx = transport.pushed();
    // 每次都应从设备要求的 offset 原样回发对应片段
    assert!(tx.windows(20).any(|w| w == &programmer_bytes[0..20]));
    assert!(tx.windows(16).any(|w| w == &programmer_bytes[8..24]));
    assert!(tx.windows(24).any(|w| w == &programmer_bytes[40..64]));
    assert_eq!(progress.lock().unwrap().last(), Some(&(64, 64)));
    // 乱序请求留了 debug 日志（UI 会过滤），便于复核
    assert!(logs.lock().unwrap().iter().any(|line| line.contains("[Sahara][DEBUG]")));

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

/// 真机回归（2026-12-26，联想 Y700-3 / SM8650）：设备识别为 002280E1，
/// 选错 8e5 的 prog_firehose_ddr.elf 后 BootROM 回 END_TRANSFER 状态 0x29。
/// 报错必须带芯片、引导文件名和下一步建议，不能再只显示 UNKNOWN_STATUS。
#[test]
fn upload_programmer_0x29_names_detected_chip_and_programmer() {
    let programmer = temp_programmer(&[1, 2, 3, 4]);

    let mut rx = Vec::new();
    rx.extend_from_slice(&hello_packet(2));
    rx.extend_from_slice(&end_transfer_packet(0x29));

    let mut transport = VecTransport::new(&rx);
    let cancelled = AtomicBool::new(false);
    let (callbacks, _, _) = collecting();

    let mut status = 0u32;
    let mut info = kun_core::DeviceInfo::default();
    info.model = "SM8650 (Snapdragon 8 Gen 3)".to_string();
    info.msm_id = "002280e1".to_string();
    let result = {
        let mut client = SaharaClient::new(&mut transport, &cancelled, callbacks);
        client.upload_programmer(&programmer, &mut info, false, Some(&mut status))
    };
    let err = result.expect_err("0x29 必须报错");
    let message = err.to_string();
    assert!(message.contains("0x29"), "{message}");
    assert!(message.contains("SM8650"), "{message}");
    assert!(message.contains("kun_test_programmer_"), "{message}");
    assert!(message.contains("引导文件"), "{message}");
    assert!(!message.contains("UNKNOWN_STATUS"), "{message}");
    assert_eq!(status, 0x29);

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

#[derive(Default)]
struct CountingWriter {
    len: u64,
    head: Vec<u8>,
    tail: Vec<u8>,
}

impl Write for CountingWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.head.len() < 8 {
            let take = (8 - self.head.len()).min(buf.len());
            self.head.extend_from_slice(&buf[..take]);
        }
        if buf.len() >= 8 {
            self.tail = buf[buf.len() - 8..].to_vec();
        } else {
            self.tail.extend_from_slice(buf);
            if self.tail.len() > 8 {
                self.tail.drain(..self.tail.len() - 8);
            }
        }
        self.len += buf.len() as u64;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// 不预置几百 MiB 的假设备：按需生成重复的 1 MiB 图案，并记录每次 RAW 读请求大小。
struct SyntheticReadTransport {
    total: u64,
    delivered: u64,
    pattern: Vec<u8>,
    read_sizes: Vec<usize>,
}

impl SyntheticReadTransport {
    fn new(total: u64) -> Self {
        let pattern = (0..1024 * 1024).map(|i| (i % 251) as u8).collect();
        Self { total, delivered: 0, pattern, read_sizes: Vec::new() }
    }
}

impl Transport for SyntheticReadTransport {
    fn is_open(&self) -> bool { true }
    fn clear(&mut self) {}
    fn write_all(&mut self, _data: &[u8], _timeout_ms: u64) -> kun_core::Result<()> { Ok(()) }
    fn peek_exactly(&mut self, _size: usize, _timeout_ms: u64) -> kun_core::Result<Vec<u8>> {
        Err(kun_core::Error::protocol("测试传输不支持 peek"))
    }
    fn read_exactly(&mut self, _size: usize, _timeout_ms: u64) -> kun_core::Result<Vec<u8>> {
        Err(kun_core::Error::protocol("测试传输不支持 read_exactly"))
    }
    fn read_until(&mut self, _marker: &[u8], _max_size: usize, _timeout_ms: u64) -> kun_core::Result<Vec<u8>> {
        // enter_raw_mode 与最终完成各要一个 ACK；RAW 数据只走 read_into。
        Ok(frame(r#"<response value="ACK" rawmode="true" />"#))
    }
    fn read_into(&mut self, out: &mut [u8], _timeout_ms: u64) -> kun_core::Result<usize> {
        if self.delivered + out.len() as u64 > self.total {
            return Err(kun_core::Error::protocol("测试设备数据不足以填满请求"));
        }
        let plen = self.pattern.len();
        let mut written = 0usize;
        while written < out.len() {
            let off = ((self.delivered as usize) + written) % plen;
            let n = (plen - off).min(out.len() - written);
            out[written..written + n].copy_from_slice(&self.pattern[off..off + n]);
            written += n;
        }
        self.read_sizes.push(out.len());
        self.delivered += out.len() as u64;
        Ok(out.len())
    }
    fn buffered_bytes(&self) -> usize { 0 }
}

#[test]
fn raw_file_read_has_no_size_cap_and_streams_in_bounded_memory() {
    // 256 MiB + 4096：旧 byte-array 路径会在 256 MiB 处拒绝；文件回读必须照常完成。
    let sector_size = 4096u32;
    let sectors = (256 * 1024 * 1024 / sector_size as u64) + 1;
    let total = sectors * sector_size as u64;
    assert!(total > 256 * 1024 * 1024);

    let mut transport = SyntheticReadTransport::new(total);
    let pattern = transport.pattern.clone();
    let cancelled = AtomicBool::new(false);
    let (callbacks, progress, _) = collecting();
    let mut client = FirehoseClient::new(&mut transport, &cancelled, callbacks);
    let mut writer = CountingWriter::default();
    let got = client
        .read_to_writer(&mut writer, 0, sectors, 0, sector_size, "hybridswap", "hybridswap.bin")
        .expect("大分区 RAW 回读必须流式成功");
    assert_eq!(got, total);
    assert_eq!(writer.len, total, "全部字节都应按顺序交给 writer");
    assert_eq!(writer.head, pattern[..8], "文件头必须与设备字节一致");
    for i in 0..8usize {
        let global = (total - 8 + i as u64) as usize;
        assert_eq!(writer.tail[i], pattern[global % pattern.len()], "文件尾必须与设备字节一致");
    }
    assert_eq!(transport.delivered, total);
    assert_eq!(transport.read_sizes.len() as u64, total.div_ceil(firehose::READ_CHUNK_CAP));
    assert!(transport.read_sizes.iter().all(|&n| n <= firehose::READ_CHUNK_CAP as usize));
    assert_eq!(progress.lock().unwrap().last(), Some(&(total, total)));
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

/// 1.0.0 beta 真机日志的**真实**形态：9008devprg 是多轮引导（Sahara v3）。
///
/// 每轮结束的 12 字节 `DONE_RESPONSE` 在 offset 8 带 status：0 = 设备还有镜像
/// 待发送（会重新发 Hello 进入下一轮），1 = 全部完成。第 1 阶段只请求
/// sequencer_ram（59）→ status=0；设备执行完前置镜像重新 Hello，第 2 阶段才
/// 请求 programmer（13）→ status=1。
#[test]
fn upload_firmware_images_continues_into_second_stage() {
    let sequencer = [0x59u8; 32];
    let programmer = [0x13u8; 48];
    let seq_path = temp_programmer(&sequencer);
    let prog_path = temp_programmer(&programmer);

    let mut rx = hello_packet(2);
    // 第 1 阶段：只要 sequencer，DONE_RESPONSE status=0 表示还有镜像待发送
    rx.extend_from_slice(&read_data_packet_for(59, sequencer.len() as u32));
    rx.extend_from_slice(&end_transfer_packet(0));
    rx.extend_from_slice(&done_response_packet_status(0));
    // 第 2 阶段：设备执行完前置镜像，重新 Hello 并要 programmer
    rx.extend_from_slice(&hello_packet(3));
    rx.extend_from_slice(&read_data_packet_for(13, programmer.len() as u32));
    rx.extend_from_slice(&end_transfer_packet(0));
    rx.extend_from_slice(&done_response_packet_status(1));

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

/// 联想 Y700 五代骁龙 8e5 真机日志（2026-12-26）回归：前两轮都没有请求 programmer（13），
/// 第 2 轮 `DONE_RESPONSE status=0` 后设备还会重新 Hello 进入第 3 轮。
/// 旧实现写死「最多两轮」，第 2 轮结束就 return，随后 configure 等 NOP 12898 ms 超时。
#[test]
fn upload_firmware_images_follows_three_stage_sahara_v3_sequence() {
    let sequencer = [0x59u8; 32];
    let xbl = [0x21u8; 40];
    let programmer = [0x13u8; 48];
    let config = [0x38u8; 24];
    let seq_path = temp_programmer(&sequencer);
    let xbl_path = temp_programmer(&xbl);
    let prog_path = temp_programmer(&programmer);
    let cfg_path = temp_programmer(&config);

    let mut rx = hello_packet(3);
    // 第 1 轮：sequencer_ram（59）→ 还有
    rx.extend_from_slice(&read_data_packet_for(59, sequencer.len() as u32));
    rx.extend_from_slice(&end_transfer_packet(0));
    rx.extend_from_slice(&done_response_packet_status(0));
    // 第 2 轮：xbl_sc（21）等前置镜像 → 仍有
    rx.extend_from_slice(&hello_packet(3));
    rx.extend_from_slice(&read_data_packet_for(21, xbl.len() as u32));
    rx.extend_from_slice(&end_transfer_packet(0));
    rx.extend_from_slice(&done_response_packet_status(0));
    // 第 3 轮：programmer（13）+ xbl_config_devprg（38）→ 全部完成
    rx.extend_from_slice(&hello_packet(3));
    rx.extend_from_slice(&read_data_packet_for(13, programmer.len() as u32));
    rx.extend_from_slice(&read_data_packet_for(38, config.len() as u32));
    rx.extend_from_slice(&end_transfer_packet(0));
    rx.extend_from_slice(&done_response_packet_status(1));

    let mut transport = VecTransport::new(&rx);
    let cancelled = AtomicBool::new(false);
    let (callbacks, progress, logs) = collecting();
    let mut device_info = kun_core::DeviceInfo::default();
    let images: Vec<(u32, &std::path::Path)> = vec![
        (59, seq_path.as_path()),
        (21, xbl_path.as_path()),
        (13, prog_path.as_path()),
        (38, cfg_path.as_path()),
    ];
    {
        let mut client = SaharaClient::new(&mut transport, &cancelled, callbacks);
        client
            .upload_firmware_images(&images, &mut device_info, false, 13)
            .expect("三轮引导应一路传完 programmer 并正常收尾");
    }

    let tx = transport.pushed();
    for (name, bytes) in [
        ("sequencer", &sequencer[..]),
        ("xbl", &xbl[..]),
        ("programmer", &programmer[..]),
        ("config", &config[..]),
    ] {
        assert!(
            tx.windows(bytes.len()).any(|w| w == bytes),
            "第 3 轮场景里 {name} 必须发出"
        );
    }
    let logs = logs.lock().unwrap();
    assert!(
        logs.iter().any(|line| line.contains("Sahara 进入第 3 阶段")),
        "必须进入第 3 阶段：{logs:?}"
    );
    assert!(
        !logs.iter().any(|line| line.contains("从未请求引导镜像")),
        "programmer 已请求，不该再报清单不匹配：{logs:?}"
    );
    let total = (sequencer.len() + xbl.len() + programmer.len() + config.len()) as u64;
    assert_eq!(
        progress.lock().unwrap().last().copied(),
        Some((total, total)),
        "最终进度应到 4 个镜像总字节数"
    );

    for p in [seq_path, xbl_path, prog_path, cfg_path] {
        let _ = std::fs::remove_file(p);
    }
}

/// 设备收完 programmer（13）后直接跳进 Firehose、不再回 DONE_RESPONSE：静默按成功处理。
#[test]
fn upload_firmware_images_allows_silence_after_programmer_done() {
    let programmer = [0x13u8; 48];
    let prog_path = temp_programmer(&programmer);

    let mut rx = hello_packet(3);
    rx.extend_from_slice(&read_data_packet_for(13, programmer.len() as u32));
    rx.extend_from_slice(&end_transfer_packet(0));
    // 注意：没有 DONE_RESPONSE —— 模拟设备把控制权交给 Firehose

    let mut transport = VecTransport::new(&rx);
    let cancelled = AtomicBool::new(false);
    let (callbacks, progress, logs) = collecting();
    let mut device_info = kun_core::DeviceInfo::default();
    let images: Vec<(u32, &std::path::Path)> = vec![(13, prog_path.as_path())];
    {
        let mut client = SaharaClient::new(&mut transport, &cancelled, callbacks);
        client
            .upload_firmware_images(&images, &mut device_info, false, 13)
            .expect("programmer 发完设备不回 DONE_RESPONSE 时应按已进入 Firehose 成功返回");
    }
    let logs = logs.lock().unwrap();
    assert!(
        logs.iter().any(|line| line.contains("按已进入 Firehose 处理")),
        "应留下转入 Firehose 的诊断日志：{logs:?}"
    );
    assert_eq!(
        progress.lock().unwrap().last().copied(),
        Some((programmer.len() as u64, programmer.len() as u64))
    );
    let _ = std::fs::remove_file(&prog_path);
}

/// DONE_RESPONSE 的 status 只有 0/1 两种合法值；其它值说明协议/固件异常，不能硬当完成。
#[test]
fn upload_firmware_images_rejects_unknown_done_status() {
    let img = [0x21u8; 16];
    let path = temp_programmer(&img);

    let mut rx = hello_packet(3);
    rx.extend_from_slice(&read_data_packet_for(21, img.len() as u32));
    rx.extend_from_slice(&end_transfer_packet(0));
    rx.extend_from_slice(&done_response_packet_status(2));

    let mut transport = VecTransport::new(&rx);
    let cancelled = AtomicBool::new(false);
    let (callbacks, _, _) = collecting();
    let mut device_info = kun_core::DeviceInfo::default();
    let images: Vec<(u32, &std::path::Path)> = vec![(21, path.as_path())];
    let err = {
        let mut client = SaharaClient::new(&mut transport, &cancelled, callbacks);
        client
            .upload_firmware_images(&images, &mut device_info, false, 13)
            .expect_err("未知 DONE_RESPONSE 状态必须失败")
    };
    assert!(
        err.message.contains("DONE_RESPONSE 状态异常"),
        "错误应点明状态异常：{}",
        err.message
    );
    let _ = std::fs::remove_file(&path);
}

/// 设备明确说还有镜像待发送（status=0），却没有进入下一阶段 Hello：必须报错而不是
/// 当成引导完成（否则上层又会白等 13 秒 NOP）。
#[test]
fn upload_firmware_images_errors_when_next_stage_hello_never_arrives() {
    let img = [0x59u8; 16];
    let path = temp_programmer(&img);

    let mut rx = hello_packet(3);
    rx.extend_from_slice(&read_data_packet_for(59, img.len() as u32));
    rx.extend_from_slice(&end_transfer_packet(0));
    rx.extend_from_slice(&done_response_packet_status(0));
    // 后续无 Hello

    let mut transport = VecTransport::new(&rx);
    let cancelled = AtomicBool::new(false);
    let (callbacks, _, _) = collecting();
    let mut device_info = kun_core::DeviceInfo::default();
    let images: Vec<(u32, &std::path::Path)> = vec![(59, path.as_path())];
    let err = {
        let mut client = SaharaClient::new(&mut transport, &cancelled, callbacks);
        client
            .upload_firmware_images(&images, &mut device_info, false, 13)
            .expect_err("DONE_RESPONSE 说还有镜像但等不到下一轮 Hello 必须失败")
    };
    assert!(
        err.message.contains("等待第 2 阶段 Hello 超时"),
        "错误应点明等下一阶段 Hello 超时：{}",
        err.message
    );
    let _ = std::fs::remove_file(&path);
}
