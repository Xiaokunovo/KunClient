//! 欧加散包 `storage super-merge` 黑盒测试：没有 rawprogram XML 也能按 super_def 合并 super.img。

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

fn make_fixture(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "kun-cli-oplus-super-{}-{tag}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("META")).unwrap();
    fs::create_dir_all(root.join("IMAGES")).unwrap();
    fs::write(root.join("IMAGES/system.img"), vec![0x5Au8; 4096 * 3]).unwrap();
    fs::write(root.join("IMAGES/vendor.img"), vec![0xA5u8; 4096 * 2]).unwrap();
    let definition = serde_json::json!({
        "metadata_slots": 2,
        "virtual_ab": true,
        "block_devices": [{
            "name": "super",
            "size": 4 * 1024 * 1024u64,
            "block_size": 4096,
            "alignment": 1048576,
            "alignment_offset": 0,
            "flags": 0
        }],
        "groups": [
            { "name": "default", "maximum_size": 0 },
            { "name": "oplus_dynamic_partitions", "maximum_size": 2 * 1024 * 1024u64 }
        ],
        "partitions": [
            { "name": "system", "size": 4096 * 3, "group_name": "oplus_dynamic_partitions", "attributes": 1, "is_dynamic": true, "path": "IMAGES/system.img" },
            { "name": "vendor", "size": 4096 * 2, "group_name": "oplus_dynamic_partitions", "attributes": 1, "is_dynamic": true, "path": "IMAGES/vendor.img" }
        ],
        "super_meta": { "size": 4096 }
    });
    fs::write(
        root.join("META/super_def.10010111.json"),
        serde_json::to_vec_pretty(&definition).unwrap(),
    )
    .unwrap();
    root
}

fn flag<'a>(lines: &'a [serde_json::Value], kind: &str) -> Option<&'a serde_json::Value> {
    lines.iter().find(|line| line["type"] == kind)
}

#[test]
fn oplus_loose_dry_run_and_write_without_rawprogram() {
    let root = make_fixture("write");
    let dir = root.to_string_lossy().into_owned();
    let out_path = root.join("super.img");
    let out = out_path.to_string_lossy().into_owned();

    // 先预演：应识别为欧加散包、按 JSON 生成元数据，不落盘。
    let (stdout, stderr, code) = run(&["storage", "super-merge", "--dir", &dir, "--out", &out, "--dry-run"]);
    assert_eq!(code, 0, "stdout={stdout}\nstderr={stderr}");
    let lines = ndjson(&stdout);
    let merged = flag(&lines, "superMerge").expect("缺少 superMerge 事件");
    assert_eq!(merged["data"]["mode"], "oplus-loose");
    assert_eq!(merged["data"]["metadataCreated"], true);
    assert_eq!(merged["data"]["virtualAb"], true);
    assert_eq!(merged["data"]["blockDeviceBytes"], 4 * 1024 * 1024u64);
    assert_eq!(merged["data"]["partitions"].as_array().unwrap().len(), 2);
    assert_eq!(merged["data"]["partitions"][0]["name"], "system");
    assert_eq!(merged["data"]["partitions"][0]["extents"], 1);
    assert!(!out_path.exists(), "dry-run 不应写出文件");

    // 不带 --yes 拒绝落盘。
    let (_stdout, _stderr, code) = run(&["storage", "super-merge", "--dir", &dir, "--out", &out]);
    assert_eq!(code, 2);
    assert!(!out_path.exists());

    // --yes 真正写出 super.img。
    let (stdout, stderr, code) = run(&["storage", "super-merge", "--dir", &dir, "--out", &out, "--yes"]);
    assert_eq!(code, 0, "stdout={stdout}\nstderr={stderr}");
    let lines = ndjson(&stdout);
    let done = flag(&lines, "superMergeDone").expect("缺少 superMergeDone 事件");
    assert_eq!(done["data"]["bytes"], 4 * 1024 * 1024u64);
    assert_eq!(fs::metadata(&out_path).unwrap().len(), 4 * 1024 * 1024);
    let bytes = fs::read(&out_path).unwrap();
    assert_eq!(&bytes[1048576..1048576 + 4096 * 3], &vec![0x5Au8; 4096 * 3][..]);
    assert_eq!(&bytes[2 * 1048576..2 * 1048576 + 4096 * 2], &vec![0xA5u8; 4096 * 2][..]);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn rawprogram_package_without_metadata_blob_falls_back_to_oplus() {
    let root = make_fixture("fallback");
    // 同时带 rawprogram XML（旧流程会先被尝试），但没有 super_meta blob：
    // 旧流程失败后应回退欧加散包，按 JSON 现场生成元数据。
    fs::write(root.join("rawprogram0.xml"), "<data/>").unwrap();
    let dir = root.to_string_lossy().into_owned();
    let (stdout, stderr, code) = run(&["storage", "super-merge", "--dir", &dir, "--dry-run"]);
    assert_eq!(code, 0, "stdout={stdout}\nstderr={stderr}");
    let lines = ndjson(&stdout);
    let merged = flag(&lines, "superMerge").expect("缺少 superMerge 事件");
    assert_eq!(merged["data"]["mode"], "oplus-loose");
    assert_eq!(merged["data"]["metadataCreated"], true);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn multiple_definitions_need_explicit_def_flag() {
    let root = make_fixture("multi");
    let dir = root.to_string_lossy().into_owned();
    fs::write(root.join("META/super_def.10010112.json"), b"{}").unwrap();

    let (stdout, _stderr, code) = run(&["storage", "super-merge", "--dir", &dir, "--dry-run"]);
    assert_eq!(code, 2);
    let lines = ndjson(&stdout);
    let error = flag(&lines, "error").expect("缺少 error 事件");
    assert!(error["data"]["message"].as_str().unwrap().contains("--def"));

    let (stdout, stderr, code) = run(&[
        "storage", "super-merge", "--dir", &dir, "--def", "META/super_def.10010111.json", "--dry-run",
    ]);
    assert_eq!(code, 0, "stdout={stdout}\nstderr={stderr}");
    let lines = ndjson(&stdout);
    let merged = flag(&lines, "superMerge").expect("缺少 superMerge 事件");
    assert_eq!(merged["data"]["mode"], "oplus-loose");
    assert!(merged["data"]["definition"].as_str().unwrap().ends_with("super_def.10010111.json"));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn missing_definition_reports_notfound() {
    let root = std::env::temp_dir().join(format!("kun-cli-oplus-super-{}-empty", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let dir = root.to_string_lossy().into_owned();
    let (stdout, _stderr, code) = run(&["storage", "super-merge", "--dir", &dir, "--dry-run"]);
    assert_eq!(code, 2);
    let lines = ndjson(&stdout);
    let error = flag(&lines, "error").expect("缺少 error 事件");
    assert_eq!(error["data"]["kind"], "notfound");
    assert!(error["data"]["message"].as_str().unwrap().contains("super_def"));
    let _ = fs::remove_dir_all(&root);
}

