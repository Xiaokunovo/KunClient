//! CLI 黑盒测试：以子进程方式跑 `kunclient-cli`，验证 NDJSON 契约与 dry-run 计划。
//! 用例对应 C++ 的 cli/ headless 模式行为。

use std::io::Write;
use std::path::PathBuf;
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_kunclient-cli");

/// 跑 CLI 并**显式注入环境变量**（`KC_SKIP_LICENSE` 决定订阅闸门是否放行）。
///
/// 黑盒测试必须自己控制这个开关：否则测试结果会跟着开发机上的
/// `subscription.dat` 漂移（本地登录过 → 放行；没登录 → 拒绝），
/// 同一个用例在不同机器上结论不同。
fn run_with_env(args: &[&str], skip_license: bool) -> (String, String, i32) {
    let mut cmd = Command::new(BIN);
    cmd.args(args);
    if skip_license {
        cmd.env("KC_SKIP_LICENSE", "1");
    } else {
        cmd.env_remove("KC_SKIP_LICENSE");
        // 把状态目录指到不存在的路径，确保闸门读到的是「未登录」而不是本机缓存
        let empty = std::env::temp_dir().join("kun-cli-test-nostate");
        cmd.env("KUN_STATE_ROOT", empty);
    }
    let output = cmd.output().expect("启动 kunclient-cli 失败");
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
        output.status.code().unwrap_or(-1),
    )
}

/// 默认跑法：跳过订阅闸门（绝大多数用例只关心协议/参数行为）。
fn run(args: &[&str]) -> (String, String, i32) {
    run_with_env(args, true)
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

// ───────────────────── 订阅闸门（对齐 C++ headless 的 LICENSE_REQUIRED）────────

/// 未登录 + 破坏性动作 → 退出码 3 + LICENSE_REQUIRED 事件。
/// 这是与 C++ `HeadlessController::kLicenseExitCode` / `licenseRequired()` 的对外契约。
#[test]
fn destructive_action_without_license_emits_license_required() {
    let dir = temp_package();
    let (stdout, _, code) = run_with_env(
        &[
            "edl",
            "flash",
            "--port",
            "COM99",
            "--programmer",
            "prog.melf",
            "--package",
            dir.to_str().unwrap(),
            "--yes",
        ],
        false,
    );
    assert_eq!(code, 3, "未授权时退出码必须是 3（kLicenseExitCode）");
    let lines = ndjson_lines(&stdout);
    let err = lines.iter().find(|l| l["type"] == "error").expect("必须输出 error 事件");
    assert_eq!(err["data"]["code"], "LICENSE_REQUIRED");
    assert_eq!(err["data"]["ok"], false);
    assert!(!err["data"]["reason"].as_str().unwrap_or("").is_empty(), "必须给出可读原因");
}

/// 只读动作不受订阅闸门影响（查端口不该要会员）。
#[test]
fn readonly_action_is_not_gated() {
    let (stdout, _, code) = run_with_env(&["edl", "ports"], false);
    assert_eq!(code, 0, "只读动作不应被闸门拦下");
    let lines = ndjson_lines(&stdout);
    assert_eq!(lines[0]["type"], "edlPorts");
}

/// `--dry-run` 只打印计划、不碰设备，因此不需要订阅。
#[test]
fn dry_run_is_not_gated() {
    let dir = temp_package();
    let (_, _, code) = run_with_env(
        &[
            "edl",
            "flash",
            "--port",
            "COM99",
            "--programmer",
            "prog.melf",
            "--package",
            dir.to_str().unwrap(),
            "--dry-run",
        ],
        false,
    );
    assert_eq!(code, 0, "dry-run 不应被订阅闸门拦下");
}

/// `KC_SKIP_LICENSE=1` 是 CI/排障总开关，必须能放行破坏性动作。
#[test]
fn skip_license_env_bypasses_gate() {
    let dir = temp_package();
    let (_, _, code) = run_with_env(
        &[
            "edl",
            "flash",
            "--port",
            "COM99",
            "--programmer",
            "prog.melf",
            "--package",
            dir.to_str().unwrap(),
        ],
        true,
    );
    // 放行后走到参数校验：缺 --yes → 64（而不是闸门的 3）
    assert_eq!(code, 64, "KC_SKIP_LICENSE=1 时应放行到参数校验阶段");
}

// ───────────────────── 刷机历史（flash-history.jsonl）────────────────────────

/// 历史读写闭环：append → list → export → clear（clear 必须 --yes）。
#[test]
fn history_roundtrip() {
    let state = std::env::temp_dir().join(format!(
        "kun-cli-hist-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&state).unwrap();

    let run_hist = |args: &[&str]| {
        let output = Command::new(BIN)
            .args(args)
            .env("KUN_STATE_ROOT", &state)
            .env("KC_SKIP_LICENSE", "1")
            .output()
            .expect("启动 kunclient-cli 失败");
        (
            String::from_utf8_lossy(&output.stdout).into_owned(),
            output.status.code().unwrap_or(-1),
        )
    };

    // 1) 空库
    let (stdout, code) = run_hist(&["history", "list"]);
    assert_eq!(code, 0);
    let doc = ndjson_lines(&stdout);
    assert_eq!(doc[0]["data"]["total"], 0);

    // 2) 追加两条（一条成功一条失败）
    let (_, code) = run_hist(&[
        "history", "append", "--operation", "写入分区", "--device", "COM9",
        "--success", "--message", "完成", "--duration-ms", "1200",
    ]);
    assert_eq!(code, 0);
    let (_, code) = run_hist(&[
        "history", "append", "--operation", "整盘清零", "--message", "设备拒绝",
    ]);
    assert_eq!(code, 0);

    // 3) 列表：最新在前，统计正确
    let (stdout, _) = run_hist(&["history", "list"]);
    let doc = ndjson_lines(&stdout);
    assert_eq!(doc[0]["data"]["total"], 2);
    assert_eq!(doc[0]["data"]["success"], 1);
    assert_eq!(doc[0]["data"]["failed"], 1);
    assert_eq!(doc[0]["data"]["records"][0]["operation"], "整盘清零", "最新记录必须排最前");

    // 4) 导出 CSV 带 BOM，能被 Excel 直接打开
    let csv = state.join("out.csv");
    let (_, code) = run_hist(&["history", "export", "--out", csv.to_str().unwrap()]);
    assert_eq!(code, 0);
    let text = std::fs::read(&csv).unwrap();
    assert!(text.starts_with(&[0xEF, 0xBB, 0xBF]), "CSV 必须带 UTF-8 BOM");
    let body = String::from_utf8_lossy(&text[3..]).into_owned();
    assert!(body.contains("写入分区"));
    assert!(body.contains("整盘清零"));

    // 5) 清空必须显式 --yes（不可恢复的破坏性动作）
    let (stdout, code) = run_hist(&["history", "clear"]);
    assert_eq!(code, 64, "没有 --yes 时必须拒绝");
    let doc = ndjson_lines(&stdout);
    assert_eq!(doc[0]["data"]["kind"], "confirm");
    let (_, code) = run_hist(&["history", "clear", "--yes"]);
    assert_eq!(code, 0);
    let (stdout, _) = run_hist(&["history", "list"]);
    assert_eq!(ndjson_lines(&stdout)[0]["data"]["total"], 0);

    std::fs::remove_dir_all(&state).ok();
}

// ------------------------------------------------- 镜像与 ROM 工具（2026-12-31 落地）

#[test]
fn tools_device_code_lookup_both_directions() {
    let (stdout, _, code) = run(&["tools", "device-code", "--code", "plz110"]);
    assert_eq!(code, 0, "stdout={stdout}");
    let lines = ndjson_lines(&stdout);
    assert_eq!(lines[0]["type"], "deviceCode");
    assert_eq!(lines[0]["data"]["code"], "PLZ110");
    assert_eq!(lines[0]["data"]["modelName"], "一加15T");

    let (stdout, _, code) = run(&["tools", "device-code", "--model", "一加15T"]);
    assert_eq!(code, 0, "stdout={stdout}");
    let lines = ndjson_lines(&stdout);
    assert_eq!(lines[0]["type"], "deviceCode");
    assert_eq!(lines[0]["data"]["code"], "PLZ110");

    let (stdout, _, code) = run(&["tools", "device-code", "--code", "NOPE000"]);
    assert_eq!(code, 2);
    let lines = ndjson_lines(&stdout);
    assert_eq!(lines[0]["type"], "error");
    assert_eq!(lines[0]["data"]["kind"], "device-code");
}

#[test]
fn tools_oplus_rom_searches_builtin_catalog() {
    let (stdout, _, code) = run(&["tools", "oplus-rom", "--search", "一加13"]);
    assert_eq!(code, 0, "stdout={stdout}");
    let lines = ndjson_lines(&stdout);
    assert_eq!(lines[0]["type"], "oplusRom");
    let data = &lines[0]["data"];
    assert_eq!(data["deviceCount"], 318);
    assert_eq!(data["linkCount"], 4050);
    assert!(data["matched"].as_u64().unwrap_or(0) >= 1, "应能搜到 一加13：{data}");
    let devices = data["devices"].as_array().unwrap();
    assert!(
        devices
            .iter()
            .all(|d| d["versions"].as_array().map(|v| !v.is_empty()).unwrap_or(false)),
        "每台机型都应带版本直链"
    );
    assert!(
        devices
            .iter()
            .any(|d| d["device"].as_str() == Some("一加13")),
        "应包含 一加13 条目：{devices:?}"
    );
    assert!(
        devices
            .iter()
            .flat_map(|d| d["versions"].as_array().cloned().unwrap_or_default())
            .all(|v| v["url"].as_str().map(|u| u.starts_with("http")).unwrap_or(false)),
        "每条版本都应带 http(s) 直链"
    );
}

#[test]
fn tools_avb_info_rejects_non_avb_image_with_error_event() {
    let dir = std::env::temp_dir().join(format!("kun-cli-avb-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let img = dir.join("plain.img");
    std::fs::write(&img, vec![0u8; 4096]).unwrap();
    let (stdout, _, code) = run(&["tools", "avb-info", "--file", img.to_str().unwrap()]);
    assert_eq!(code, 2, "stdout={stdout}");
    let lines = ndjson_lines(&stdout);
    assert_eq!(lines[0]["type"], "error");
    assert_eq!(lines[0]["data"]["kind"], "avb");
    std::fs::remove_dir_all(&dir).ok();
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
