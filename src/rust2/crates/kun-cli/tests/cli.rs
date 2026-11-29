//! CLI 黑盒测试：以子进程方式跑 `kunclient-cli`，验证 NDJSON 契约与 dry-run 计划。
//! 用例对应 C++ 的 cli/ headless 模式行为。

use std::io::Write;
use std::path::PathBuf;
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_kunclient-cli");

fn run(args: &[&str]) -> (String, String, i32) {
    let output = Command::new(BIN)
        .args(args)
        .output()
        .expect("启动 kunclient-cli 失败");
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
        output.status.code().unwrap_or(-1),
    )
}

fn ndjson_lines(stdout: &str) -> Vec<serde_json::Value> {
    stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("每行必须是完整 JSON 对象"))
        .collect()
}

#[test]
fn version_emits_ndjson() {
    let (stdout, _, code) = run(&["--version"]);
    assert_eq!(code, 0);
    let lines = ndjson_lines(&stdout);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["type"], "version");
    assert_eq!(lines[0]["data"]["version"], env!("CARGO_PKG_VERSION"));
    assert!(lines[0]["ts"].as_u64().unwrap_or(0) > 0);
}

#[test]
fn state_keys_match_cpp_contract() {
    let (stdout, _, code) = run(&["state-keys"]);
    assert_eq!(code, 0);
    let lines = ndjson_lines(&stdout);
    let keys = lines[0]["data"]["keys"].as_array().unwrap();
    let keys: Vec<&str> = keys.iter().map(|k| k.as_str().unwrap()).collect();
    assert_eq!(
        keys,
        vec![
            "disconnected",
            "openingPort",
            "saharaHandshake",
            "uploadingProgrammer",
            "oplusVipVerification",
            "waitingForFirehose",
            "configuring",
            "ready",
            "reading",
            "writing",
            "erasing",
            "rebooting",
            "failed"
        ]
    );
}

#[test]
fn unknown_command_exits_64() {
    let (_stdout, _stderr, code) = run(&["bogus"]);
    assert_eq!(code, 64);
}

#[test]
fn edl_flash_without_yes_is_refused() {
    let dir = temp_package();
    let (stdout, _, code) = run(&[
        "edl",
        "flash",
        "--port",
        "COM99",
        "--programmer",
        "prog.melf",
        "--package",
        dir.to_str().unwrap(),
    ]);
    assert_eq!(code, 64);
    let lines = ndjson_lines(&stdout);
    assert_eq!(lines[0]["type"], "error");
    assert!(lines[0]["data"]["message"].as_str().unwrap().contains("--yes"));
}

#[test]
fn edl_flash_dry_run_prints_plan() {
    let dir = temp_package();
    let (stdout, _, code) = run(&[
        "edl",
        "flash",
        "--port",
        "COM99",
        "--programmer",
        "prog.melf",
        "--package",
        dir.to_str().unwrap(),
        "--dry-run",
    ]);
    assert_eq!(code, 0);
    let lines = ndjson_lines(&stdout);
    let plans: Vec<_> = lines.iter().filter(|l| l["type"] == "plan").collect();
    assert_eq!(plans.len(), 1);
    assert_eq!(plans[0]["data"]["filename"], "system.img");
    let result = lines.iter().find(|l| l["type"] == "result").expect("必须输出 result");
    assert_eq!(result["data"]["dryRun"], true);
}

#[test]
fn edl_ping_without_device_fails_cleanly() {
    let (stdout, _, code) = run(&["edl", "ping", "--port", "COM99"]);
    assert_eq!(code, 2);
    let lines = ndjson_lines(&stdout);
    assert_eq!(lines[0]["type"], "error");
    assert_eq!(lines[0]["data"]["kind"], "transport");
}

// ------------------------------------------------------------- 测试辅助

fn temp_package() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "kun_cli_test_pkg_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("rawprogram0.xml"),
        br#"<?xml version="1.0" ?><data><program filename="system.img" label="system" start_sector="100" physical_partition_number="0" SECTOR_SIZE_IN_BYTES="4096" num_partition_sectors="10" sparse="false"/></data>"#,
    )
    .unwrap();
    let mut file = std::fs::File::create(dir.join("system.img")).unwrap();
    file.write_all(&[0xAAu8; 4096]).unwrap();
    dir
}
