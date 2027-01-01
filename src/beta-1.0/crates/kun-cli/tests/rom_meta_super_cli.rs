//! ROM 工具箱的 Meta Super 黑盒测试：MY_MANIFEST 的 NV 选择 super_def，
//! 预检不写盘，`--yes` 才生成可被 lpunpack 解析的 raw super.img。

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

fn events(stdout: &str) -> Vec<serde_json::Value> {
    stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("每行必须是完整 JSON 对象"))
        .collect()
}

fn fixture(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "kun-cli-rom-meta-super-{}-{tag}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("META")).unwrap();
    fs::create_dir_all(root.join("IMAGES")).unwrap();
    fs::create_dir_all(root.join("MY_MANIFEST")).unwrap();
    fs::write(root.join("IMAGES/system.img"), vec![0x5Au8; 4096 * 3]).unwrap();
    fs::write(root.join("IMAGES/vendor.img"), vec![0xA5u8; 4096 * 2]).unwrap();
    let definition = serde_json::json!({
        "metadata_slots": 2,
        "virtual_ab": false,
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
            { "name": "oplus_dynamic_partitions", "maximum_size": 0 }
        ],
        "partitions": [
            {
                "name": "system", "size": 4096 * 3,
                "group_name": "oplus_dynamic_partitions", "attributes": 1,
                "is_dynamic": true, "path": "IMAGES/system.img"
            },
            {
                "name": "vendor", "size": 4096 * 2,
                "group_name": "oplus_dynamic_partitions", "attributes": 1,
                "is_dynamic": true, "path": "IMAGES/vendor.img"
            }
        ]
    });
    fs::write(
        root.join("META/super_def.10010111.json"),
        serde_json::to_vec_pretty(&definition).unwrap(),
    )
    .unwrap();
    fs::write(
        root.join("MY_MANIFEST/build.10010111.prop"),
        "ro.build.oplus_nv_id=10010111\nro.vendor.oplus.market.name=OnePlus Pad Test\nro.build.display.id=OS16_10010111\nro.oplus.pipeline_key=PIPE-TEST\n",
    )
    .unwrap();
    root
}

fn find<'a>(events: &'a [serde_json::Value], kind: &str) -> &'a serde_json::Value {
    events
        .iter()
        .find(|event| event["type"] == kind)
        .unwrap_or_else(|| panic!("没有找到 {kind} 事件"))
}

#[test]
fn scan_dry_run_and_build_meta_super() {
    let root = fixture("happy");
    let dir = root.to_str().unwrap();

    let (out, err, code) = run(&["storage", "rom-scan", "--dir", dir]);
    assert_eq!(code, 0, "stdout={out}\nstderr={err}");
    let scan = events(&out);
    let data = &find(&scan, "romScan")["data"];
    assert_eq!(data["model"], "OnePlus Pad Test");
    assert_eq!(data["nvId"], "10010111");
    assert_eq!(data["configRel"], "META/super_def.10010111.json");
    assert_eq!(data["manifest"], "MY_MANIFEST/build.10010111.prop");
    assert_eq!(data["displayId"], "OS16_10010111");

    let (out, err, code) = run(&["storage", "rom-build", "--dir", dir, "--dry-run"]);
    assert_eq!(code, 0, "stdout={out}\nstderr={err}");
    let dry = events(&out);
    let plan = &find(&dry, "romPlan")["data"];
    assert_eq!(plan["dryRun"], true);
    assert_eq!(plan["metadataCreated"], true);
    assert_eq!(plan["partitions"].as_array().unwrap().len(), 2);
    assert!(!root.join("ROM_OUT/super.img").exists(), "预检不应写盘");

    // 没有 --yes 必须拒绝写盘。
    let (_, _, code) = run(&["storage", "rom-build", "--dir", dir]);
    assert_ne!(code, 0);
    assert!(!root.join("ROM_OUT/super.img").exists(), "未确认时不应写盘");

    let out_img = root.join("ROM_OUT/custom-super.img");
    let (out, err, code) = run(&[
        "storage",
        "rom-build",
        "--dir",
        dir,
        "--out",
        out_img.to_str().unwrap(),
        "--yes",
    ]);
    assert_eq!(code, 0, "stdout={out}\nstderr={err}");
    let built = events(&out);
    let done = &find(&built, "romBuildDone")["data"];
    assert_eq!(done["partitions"], 2);
    assert_eq!(done["bytes"], 4 * 1024 * 1024);
    assert_eq!(fs::metadata(&out_img).unwrap().len(), 4 * 1024 * 1024);

    // 写出的 super.img 可被现有 lpunpack 解析，并保留两个分区。
    let (out, err, code) = run(&[
        "storage",
        "lpunpack",
        "--file",
        out_img.to_str().unwrap(),
        "--list",
    ]);
    assert_eq!(code, 0, "stdout={out}\nstderr={err}");
    let listed = events(&out);
    let names: Vec<&str> = find(&listed, "lpunpack")["data"]["partitions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["name"].as_str())
        .collect();
    assert!(names.contains(&"system"), "names={names:?}");
    assert!(names.contains(&"vendor"), "names={names:?}");

    // 默认拒绝覆盖既有输出；加 --overwrite 才替换。
    let (_, _, code) = run(&[
        "storage",
        "rom-build",
        "--dir",
        dir,
        "--out",
        out_img.to_str().unwrap(),
        "--yes",
    ]);
    assert_ne!(code, 0);
    let (_, _, code) = run(&[
        "storage",
        "rom-build",
        "--dir",
        dir,
        "--out",
        out_img.to_str().unwrap(),
        "--yes",
        "--overwrite",
    ]);
    assert_eq!(code, 0);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn explicit_definition_selects_when_manifest_has_multiple_nvs() {
    let root = fixture("multi");
    let dir = root.to_str().unwrap();
    fs::write(
        root.join("META/super_def.10010112.json"),
        fs::read(root.join("META/super_def.10010111.json")).unwrap(),
    )
    .unwrap();
    fs::write(
        root.join("MY_MANIFEST/build.10010112.prop"),
        "ro.build.oplus_nv_id=10010112\nro.vendor.oplus.market.name=OnePlus Tablet Pro\nro.build.display.id=OS16_10010112\n",
    )
    .unwrap();

    let (_, _, code) = run(&["storage", "rom-scan", "--dir", dir]);
    assert_ne!(code, 0, "两个 NV 都匹配时不能擅自猜");

    let (out, err, code) = run(&[
        "storage",
        "rom-scan",
        "--dir",
        dir,
        "--def",
        "META/super_def.10010112.json",
    ]);
    assert_eq!(code, 0, "stdout={out}\nstderr={err}");
    let scanned = events(&out);
    let data = &find(&scanned, "romScan")["data"];
    assert_eq!(data["nvId"], "10010112");
    assert_eq!(data["model"], "OnePlus Tablet Pro");
    assert_eq!(data["configRel"], "META/super_def.10010112.json");
    let _ = fs::remove_dir_all(&root);
}
