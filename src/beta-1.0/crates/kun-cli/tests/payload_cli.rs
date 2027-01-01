//! CLI 黑盒测试：`storage payload` / `storage payload-extract`（2027-01-01 Payload 提取窗口要用真实清单）。
//!
//! 用一个手工构造的最小 CrAU payload.bin 验证：
//!   · `storage payload` 的 `payload` 事件带 `list` 明细（name / size / dataBytes / operations），
//!     界面不再写死假分区；`partitions` 仍保留为数量（旧调用方兼容）。
//!   · `storage payload-extract --partitions "boot" --yes` 只写出勾选的分区。

use std::fs;
use std::path::PathBuf;
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_kunclient-cli");

fn run(args: &[&str]) -> (String, String, i32) {
    let output = Command::new(BIN)
        .args(args)
        .env("KC_SKIP_LICENSE", "1")
        .output()
        .expect("启动 kunclient-cli 失败");
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
        output.status.code().unwrap_or(-1),
    )
}

fn ndjson(stdout: &str) -> Vec<serde_json::Value> {
    stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("每行必须是完整 JSON 对象"))
        .collect()
}

fn flag<'a>(lines: &'a [serde_json::Value], kind: &str) -> Option<&'a serde_json::Value> {
    lines.iter().find(|line| line["type"] == kind)
}

// ── 最小 protobuf 编码（manifest 是 `install_operation` 的序列化）────────────

fn push_varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push((value as u8 & 0x7F) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn push_tag(out: &mut Vec<u8>, field: u32, wire: u32) {
    push_varint(out, ((field as u64) << 3) | wire as u64);
}

fn push_bytes(out: &mut Vec<u8>, field: u32, payload: &[u8]) {
    push_tag(out, field, 2);
    push_varint(out, payload.len() as u64);
    out.extend_from_slice(payload);
}

fn extent(start_block: u64, blocks: u64) -> Vec<u8> {
    let mut out = Vec::new();
    push_tag(&mut out, 1, 0);
    push_varint(&mut out, start_block);
    push_tag(&mut out, 2, 0);
    push_varint(&mut out, blocks);
    out
}

fn operation(type_: u64, data_offset: u64, data_length: u64, extents: &[(u64, u64)]) -> Vec<u8> {
    let mut out = Vec::new();
    push_tag(&mut out, 1, 0);
    push_varint(&mut out, type_);
    push_tag(&mut out, 2, 0);
    push_varint(&mut out, data_offset);
    push_tag(&mut out, 3, 0);
    push_varint(&mut out, data_length);
    for &(s, n) in extents {
        push_bytes(&mut out, 6, &extent(s, n));
    }
    out
}

fn partition(name: &str, size: u64, ops: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    push_bytes(&mut out, 1, name.as_bytes());
    let mut info = Vec::new();
    push_tag(&mut info, 1, 0);
    push_varint(&mut info, size);
    push_bytes(&mut out, 7, &info);
    for op in ops {
        push_bytes(&mut out, 8, op);
    }
    out
}

fn build_payload(parts: &[Vec<u8>], data: &[u8]) -> Vec<u8> {
    let mut manifest = Vec::new();
    for p in parts {
        push_bytes(&mut manifest, 13, p);
    }
    let mut payload = Vec::new();
    payload.extend_from_slice(b"CrAU");
    payload.extend_from_slice(&2u64.to_be_bytes());
    payload.extend_from_slice(&(manifest.len() as u64).to_be_bytes());
    payload.extend_from_slice(&0u32.to_be_bytes());
    payload.extend_from_slice(&manifest);
    payload.extend_from_slice(data);
    payload
}

fn make_payload(tag: &str) -> (PathBuf, PathBuf) {
    let root = std::env::temp_dir().join(format!("kun-cli-payload-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    // boot：8192 字节（2 块）REPLACE；vendor_boot：4096 字节（1 块）REPLACE；
    // dtbo：8192 字节 = ZERO(1 块) + REPLACE(1 块)。
    let boot = partition(
        "boot",
        8192,
        &[operation(0, 0, 8192, &[(0, 2)])],
    );
    let vendor_boot = partition(
        "vendor_boot",
        4096,
        &[operation(0, 8192, 4096, &[(0, 1)])],
    );
    let dtbo = partition(
        "dtbo",
        8192,
        &[operation(6, 0, 0, &[(0, 1)]), operation(0, 12288, 4096, &[(1, 1)])],
    );
    let mut data = Vec::new();
    data.extend_from_slice(&vec![0x5Au8; 8192]);
    data.extend_from_slice(&vec![0xA5u8; 4096]);
    data.extend_from_slice(&vec![0x3Cu8; 4096]);
    let payload = build_payload(&[boot, vendor_boot, dtbo], &data);
    let payload_path = root.join("payload.bin");
    fs::write(&payload_path, &payload).unwrap();
    (root, payload_path)
}

#[test]
fn payload_inspect_lists_real_partitions() {
    let (root, payload_path) = make_payload("inspect");
    let file = payload_path.to_string_lossy().into_owned();
    let (stdout, stderr, code) = run(&["storage", "payload", "--file", &file]);
    assert_eq!(code, 0, "stdout={stdout}\nstderr={stderr}");
    let lines = ndjson(&stdout);
    let ev = flag(&lines, "payload").expect("缺少 payload 事件");
    assert_eq!(ev["data"]["partitions"], 3, "partitions 仍是数量（旧调用方兼容）");
    assert!(ev["data"]["manifestSize"].as_u64().unwrap_or(0) > 0);
    let list = ev["data"]["list"].as_array().expect("payload 事件必须带 list 明细");
    let names: Vec<&str> = list.iter().map(|p| p["name"].as_str().unwrap()).collect();
    assert_eq!(names, vec!["boot", "vendor_boot", "dtbo"]);
    assert_eq!(list[0]["size"], 8192);
    assert_eq!(list[0]["dataBytes"], 8192);
    assert_eq!(list[0]["operations"], 1);
    assert_eq!(list[1]["size"], 4096);
    assert_eq!(list[2]["size"], 8192);
    assert_eq!(list[2]["operations"], 2);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn payload_extract_only_selected_partitions() {
    let (root, payload_path) = make_payload("extract");
    let file = payload_path.to_string_lossy().into_owned();
    let out_dir = root.join("out");
    let out = out_dir.to_string_lossy().into_owned();

    // 不写 --yes 拒绝落盘
    let (stdout, _, code) = run(&["storage", "payload-extract", "--file", &file, "--out", &out]);
    assert_eq!(code, 2);
    let lines = ndjson(&stdout);
    assert_eq!(flag(&lines, "error").unwrap()["data"]["kind"], "confirm");
    assert!(!out_dir.exists());

    // 只勾 boot + dtbo
    let (stdout, stderr, code) = run(&[
        "storage", "payload-extract", "--file", &file, "--out", &out,
        "--partitions", "boot,dtbo", "--yes",
    ]);
    assert_eq!(code, 0, "stdout={stdout}\nstderr={stderr}");
    let lines = ndjson(&stdout);
    let done = flag(&lines, "payloadExtract").expect("缺少 payloadExtract 事件");
    assert_eq!(done["data"]["out"], out.as_str());
    let files: Vec<&str> = done["data"]["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f.as_str().unwrap())
        .collect();
    assert_eq!(files, vec!["boot.img", "dtbo.img"]);
    assert!(out_dir.join("boot.img").is_file());
    assert!(out_dir.join("dtbo.img").is_file());
    assert!(!out_dir.join("vendor_boot.img").exists(), "没勾的分区不该被写出");
    let dtbo = fs::read(out_dir.join("dtbo.img")).unwrap();
    assert_eq!(dtbo.len(), 8192);
    assert!(dtbo[..4096].iter().all(|&b| b == 0), "ZERO 段应是全 0");
    assert!(dtbo[4096..].iter().all(|&b| b == 0x3C));

    // 空 --partitions = 全部
    let all_dir = root.join("all");
    let all = all_dir.to_string_lossy().into_owned();
    let (stdout, _, code) = run(&[
        "storage", "payload-extract", "--file", &file, "--out", &all, "--partitions", "", "--yes",
    ]);
    assert_eq!(code, 0, "stdout={stdout}");
    assert!(all_dir.join("vendor_boot.img").is_file());
    assert!(all_dir.join("boot.img").is_file());
    let _ = fs::remove_dir_all(&root);
}
