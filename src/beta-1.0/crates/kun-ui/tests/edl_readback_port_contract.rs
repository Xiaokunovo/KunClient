//! 回归契约（2026-12-26 用户反馈）：
//! 1) EDL 回读分区不能空跑 `edl read --out`（报「至少给一个 --partition <分区名>」）：
//!    必须先勾选回读分区、选择回读保存位置，再把 `--partition` 传给 CLI；
//! 2) 串口下拉默认空白（不再显示「自动识别」），识别到串口后显示真实 COM 口。

const MAIN: &str = include_str!("../src/main.rs");
const WORKBENCH: &str = include_str!("../ui/Workbench.slint");
const STATE: &str = include_str!("../ui/state.slint");
const BRIDGE: &str = include_str!("../src/edl_bridge.rs");
const CLI: &str = include_str!("../../kun-cli/src/main.rs");
const FIREHOSE: &str = include_str!("../../kun-edl/src/firehose.rs");

#[test]
fn edl_read_partition_requires_checked_partitions_and_backup_dir() {
    let start = MAIN.find("\"read-partition\" =>").unwrap();
    let end = MAIN[start..].find("\"baseband-backup\" =>").unwrap() + start;
    let body = &MAIN[start..end];
    assert!(body.contains("checked_partition_names()"), "必须先取勾选的分区");
    assert!(body.contains("请先在分区表勾选要回读的分区"), "没勾选要提示");
    assert!(
        body.contains("选择回读文件夹的保存位置"),
        "要让用户选回读地址（保存位置）"
    );
    assert!(body.contains("create_readback_dir"), "在所选目录下建回读子目录");
    assert!(body.contains("--partition"), "把勾选的分区名传给 CLI");
    assert!(body.contains("--out"), "回读输出目录传给 CLI");
    assert!(!body.contains("join(\"backup\")"), "不再悄悄写到隐藏 backup 目录");
}

#[test]
fn edl_cli_read_scans_all_luns_and_reports_missing_partition() {
    let start = CLI.find("fn edl_read_partition").unwrap();
    let end = CLI[start..].find("\nfn edl_sample_verify").unwrap() + start;
    let body = &CLI[start..end];
    assert!(body.contains("至少给一个 --partition <分区名>"));
    assert!(
        body.contains("(0..lun_count(args)).collect()"),
        "未指定 --lun 时跨全部 LUN 找分区"
    );
    assert!(body.contains("跳过 {name}：分区表里没有这个分区"));
}

#[test]
fn edl_file_readback_is_streamed_without_a_partition_size_cap() {
    // firehose 必须提供 writer 版本；无总大小上限，按 1 MiB 块流式写出。
    assert!(FIREHOSE.contains("pub fn read_to_writer"), "缺少流式 RAW 回读接口");
    let writer_start = FIREHOSE.find("pub fn read_to_writer").unwrap();
    let writer_end = FIREHOSE[writer_start..].find("pub fn read_to_byte_array").unwrap() + writer_start;
    let writer_body = &FIREHOSE[writer_start..writer_end];
    assert!(writer_body.contains("writer") && writer_body.contains("write_all"));
    assert!(writer_body.contains("READ_CHUNK_CAP"));
    assert!(!writer_body.contains("MAX_RAW_READ_BYTES"), "流式文件回读不能继承内存上限");
    assert!(!writer_body.contains("vec![0u8; total_bytes"), "不能按分区尺寸整块分配内存");

    // CLI 读分区 -> 流式写临时文件 -> sync -> rename，不能再先读整块 Vec 再 fs::write。
    let start = CLI.find("fn edl_read_partition").unwrap();
    let end = CLI[start..].find("\nfn edl_sample_verify").unwrap() + start;
    let read_body = &CLI[start..end];
    assert!(read_body.contains("read_to_partition_file"));
    assert!(!read_body.contains("read_to_byte_array"), "读分区必须走无上限的流式实现");
    assert!(!read_body.contains("std::fs::write(&path, &data)"), "不能先攒满 Vec 再写整份镜像");
    let helper_start = CLI.find("fn read_to_partition_file").unwrap();
    let helper_body = &CLI[helper_start..start];
    assert!(helper_body.contains(".part"), "先写临时文件，失败不污染目标");
    assert!(helper_body.contains("sync_all()"));
    assert!(helper_body.contains("std::fs::rename"));
}

#[test]
fn port_dropdown_defaults_blank_and_shows_detected_com_port() {
    assert!(STATE.contains("in-out property <string> port-value: \"\";"));
    assert!(STATE.contains("in-out property <[string]> ports: [];"));
    assert!(WORKBENCH.contains("property <[string]> port-model: DeviceBridge.ports;"));
    assert!(
        !WORKBENCH.contains("option-rename-to: \"自动识别\""),
        "不再显示「自动识别」"
    );
    assert!(MAIN.contains("fn start_port_watcher("), "后台轮询识别串口");
    assert!(
        MAIN.contains("start_port_watcher(app.as_weak());"),
        "启动时开启识别"
    );
    assert!(
        MAIN.contains("fn apply_detected_ports("),
        "识别到串口写入下拉"
    );
    assert!(BRIDGE.contains("pub fn list_serial_ports()"));
    // 只有 9008 / QDLoader 串口才显示；非 9008（COM1 通信端口等）被过滤掉 → 保持空白
    assert!(BRIDGE.contains("fn is_edl_port("));
    assert!(BRIDGE.contains("filter(|(name, kind)| is_edl_port(name, kind))"));
    // 空白时不能把哨兵「串口」再写回下拉
    assert!(!MAIN.contains("unwrap_or_else(|| \"串口\".to_string())"));
}
