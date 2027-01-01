//! 模拟 9008 设备回放「联想 Y700 8e5」云端引导包的真实发送链路。
//!
//! 不依赖真机：`VecTransport` 按 Sahara 协议预置一份两阶段设备应答流
//! （Hello → 命令模式读设备信息 → Hello → 第 1 阶段只请求 sequencer_ram 59 →
//! END_TRANSFER/DONE → 第 2 阶段 Hello → 按清单顺序请求全部 8 个镜像 → END_TRANSFER/DONE），
//! 主机侧走与客户端完全相同的代码：
//!   `sahara_programmer::load` → `edl_session::upload_sahara_images`
//!
//! 运行（需要本机归档的云端引导目录，可用 KUN_Y700_PKG_ROOT 覆盖）：
//!   cargo test -p kun-cli --test y700_8e5_sim_send -- --ignored --nocapture

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use kun_app::edl_session::upload_sahara_images;
use kun_app::sahara_programmer;
use kun_edl::transport::VecTransport;
use kun_edl::Callbacks;

const PKG_ROOT: &str = r"E:\flashtool\_archive\server\assets\loaders\firehose\联想Y700引导";
const PKGS: [&str; 2] = ["Y700 无极骁龙8e5", "Y700五代骁龙8e5"];

fn hello_packet(version: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(48);
    out.extend_from_slice(&1u32.to_le_bytes()); // SAHARA_HELLO
    out.extend_from_slice(&48u32.to_le_bytes());
    out.extend_from_slice(&version.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes()); // minimum_version
    out.extend_from_slice(&[0u8; 32]);
    out
}

fn read_data_for(image_id: u32, offset: u32, length: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(20);
    out.extend_from_slice(&3u32.to_le_bytes()); // SAHARA_READ_DATA
    out.extend_from_slice(&20u32.to_le_bytes());
    out.extend_from_slice(&image_id.to_le_bytes());
    out.extend_from_slice(&offset.to_le_bytes());
    out.extend_from_slice(&length.to_le_bytes());
    out
}

fn end_transfer_packet(status: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(16);
    out.extend_from_slice(&4u32.to_le_bytes()); // SAHARA_END_TRANSFER
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&status.to_le_bytes());
    out
}

/// 12 字节 DONE_RESPONSE：offset 8 的 status（0=还有镜像待发送，1=全部完成）。
fn done_response_packet(status: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(12);
    out.extend_from_slice(&6u32.to_le_bytes()); // SAHARA_DONE_RESPONSE
    out.extend_from_slice(&12u32.to_le_bytes());
    out.extend_from_slice(&status.to_le_bytes());
    out
}

fn command_ready_packet() -> Vec<u8> {
    let mut out = Vec::with_capacity(8);
    out.extend_from_slice(&0x0bu32.to_le_bytes()); // SAHARA_COMMAND_READY
    out.extend_from_slice(&8u32.to_le_bytes());
    out
}

/// EXECUTE_RESPONSE，数据长度 0：客户端按「命令查询尽力而为」跳过（日志可查）。
fn execute_response(command_id: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(16);
    out.extend_from_slice(&0x0eu32.to_le_bytes()); // SAHARA_EXECUTE_RESPONSE
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&command_id.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out
}

/// 按 chunk 大小把某个 image_id 的全部内容拆成 READ_DATA 请求。
fn push_reads(rx: &mut Vec<u8>, images: &[(u32, PathBuf)], image_id: u32, chunk: u32) {
    let (_, path) = images
        .iter()
        .find(|(id, _)| *id == image_id)
        .unwrap_or_else(|| panic!("清单里没有镜像 {image_id}"));
    let len = std::fs::metadata(path).expect("读取镜像元数据").len() as u32;
    let mut offset = 0u32;
    while offset < len {
        let n = chunk.min(len - offset);
        rx.extend_from_slice(&read_data_for(image_id, offset, n));
        offset += n;
    }
}

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || haystack.len() < needle.len() {
        return false;
    }
    let first = needle[0];
    let limit = haystack.len() - needle.len();
    let mut i = 0;
    while i <= limit {
        if haystack[i] == first && &haystack[i..i + needle.len()] == needle {
            return true;
        }
        i += 1;
    }
    false
}

#[test]
#[ignore = "需要本机归档的云端引导包（KUN_Y700_PKG_ROOT 或默认 _archive 路径）"]
fn cloud_y700_8e5_package_sends_through_two_stage_sahara() {
    let root = std::env::var("KUN_Y700_PKG_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(PKG_ROOT));
    let mut checked = 0;

    for name in PKGS {
        let pkg_dir = root.join(name);
        let xml = pkg_dir.join("qsahara_device_programmer.xml");
        if !xml.is_file() {
            eprintln!("跳过 {name}：找不到 {}", xml.display());
            continue;
        }
        let manifest = sahara_programmer::load(&xml).expect("云端清单应加载成功");
        assert_eq!(manifest.images.len(), 8, "{name} 应解析出 8 个镜像");
        assert_eq!(manifest.programmer_image_id, 13);
        assert_eq!(manifest.image_ids(), vec![36, 37, 21, 60, 59, 61, 13, 38]);

        // 预置设备应答流。
        let mut rx = Vec::new();
        rx.extend_from_slice(&hello_packet(3)); // 开机 Hello
        rx.extend_from_slice(&command_ready_packet());
        // 命令模式查询：序列号 / chip_id_v3 / 硬件 ID / PK Hash / SBL 版本。
        for cmd_id in [0x01u32, 0x0a, 0x02, 0x03, 0x07] {
            rx.extend_from_slice(&execute_response(cmd_id));
        }
        rx.extend_from_slice(&hello_packet(3)); // SWITCH_MODE 后重新 Hello → 映像传输

        // 第 1 阶段：只请求 sequencer_ram（59），DONE_RESPONSE status=0 → 进入下一阶段。
        push_reads(&mut rx, &manifest.images, 59, 2048);
        rx.extend_from_slice(&end_transfer_packet(0));
        rx.extend_from_slice(&done_response_packet(0));

        // 第 2 阶段：重新 Hello，按清单顺序请求全部 8 个镜像（64 KiB 一块），status=1 完成。
        rx.extend_from_slice(&hello_packet(3));
        for &(id, _) in &manifest.images {
            push_reads(&mut rx, &manifest.images, id, 64 * 1024);
        }
        rx.extend_from_slice(&end_transfer_packet(0));
        rx.extend_from_slice(&done_response_packet(1));

        let mut transport = VecTransport::new(&rx);
        let cancelled = AtomicBool::new(false);
        let logs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let progress: Arc<Mutex<Vec<(u64, u64)>>> = Arc::new(Mutex::new(Vec::new()));
        let logs_cb = Arc::clone(&logs);
        let progress_cb = Arc::clone(&progress);
        let callbacks = Callbacks::new()
            .with_log(move |line| logs_cb.lock().unwrap().push(line.to_string()))
            .with_progress(move |done, total| progress_cb.lock().unwrap().push((done, total)));

        upload_sahara_images(
            &mut transport,
            &manifest.images,
            manifest.programmer_image_id,
            true, // 与客户端默认一致（不带 --skip-identity）
            &cancelled,
            callbacks,
        )
        .unwrap_or_else(|err| panic!("{name} 发送引导失败：{err}"));

        let tx = transport.pushed();
        let mut sum = 0u64;
        for (id, path) in &manifest.images {
            let bytes = std::fs::read(path).expect("读取镜像");
            assert!(
                contains_subslice(tx, &bytes),
                "{name}：镜像 {id}（{} 字节）没有完整发出去",
                bytes.len()
            );
            sum += bytes.len() as u64;
        }
        let seq_len = std::fs::metadata(pkg_dir.join("sequencer_ram.elf"))
            .expect("sequencer_ram 元数据")
            .len();

        let last = progress
            .lock()
            .unwrap()
            .last()
            .copied()
            .expect("应有进度回调");
        assert_eq!(last, (sum, sum), "{name}：最终进度应到 8 镜像总字节数");
        // 主机发出：48(命令模式 HelloResp) + 5×12(查询) + 12(SWITCH_MODE) + 48(HelloResp)
        // + sequencer + 8(DONE) + 48(第2阶段 HelloResp) + 8 镜像 + 8(DONE)
        let expected_tx = 48 + 5 * 12 + 12 + 48 + seq_len + 8 + 48 + sum + 8;
        assert_eq!(tx.len() as u64, expected_tx, "{name}：主机发出字节数不符");

        let logs = logs.lock().unwrap();
        assert!(
            logs.iter().any(|l| l.contains("第 2 阶段")),
            "{name} 应进入第 2 阶段：{logs:?}"
        );
        assert!(
            logs.iter().any(|l| l.contains("Sahara 多镜像传输完成")),
            "{name} 应记录多镜像传输完成：{logs:?}"
        );
        println!(
            "[{name}] OK：8 镜像共 {sum} 字节（另第 1 阶段 sequencer {seq_len} 字节）已发出，日志 {} 行",
            logs.len()
        );
        checked += 1;
    }

    assert_eq!(checked, 2, "应验证两个 8e5 云端包");
}