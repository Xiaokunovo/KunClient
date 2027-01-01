//! CLI 的 `mtk` / `storage` 子命令：把已实现的协议/解析层暴露为 NDJSON。

use std::path::Path;

use serde_json::json;

use crate::{
    emit, emit_log, emit_progress, emit_total_progress, error_exit, has_flag,
    is_licensed_mtk_subcommand, opt, opt_parsed, opt_string, LICENSE_EXIT_CODE,
};

/// MTK 串口波特率：`--baud` 优先，否则读 `settings.json` 里的「串口波特率（MTK 引导）」。
///
/// 对应 C++「设置 › 刷机引擎 › 串口波特率（MTK 引导）」：老平台在 921600 下
/// 握手会丢字节，需要降速。UI 的下拉框现在真的会写进 settings.json 并被这里读到。
fn mtk_baud(args: &[String]) -> Option<u32> {
    if let Some(baud) = opt::<u32>(args, "baud").filter(|b| *b >= 9600 && *b <= 4_000_000) {
        return Some(baud);
    }
    let configured = kun_app::config::settings::AppSettings::load().engine_mtk_baud;
    if configured >= 9600 && configured <= 4_000_000 {
        Some(configured as u32)
    } else {
        None
    }
}

/// 兼容模式的包间隔：`--compat` 优先，否则读 settings.json 的 `engineCompatMode`。
fn mtk_packet_delay(args: &[String]) -> u64 {
    if has_flag(args, "compat") {
        return 3;
    }
    if kun_app::config::settings::AppSettings::load().engine_compat_mode {
        3
    } else {
        0
    }
}

/// 把 worker 的进度 / 行状态回调接上 NDJSON，让 UI 能实时画进度条和分区状态列。
///
/// - `progress`：当前分区内的字节进度（小进度条）；
/// - `totalProgress`：整个任务的进度（done 个分区完成 + 当前分区 fraction）；
/// - `rowStatus`：携带分区**名字**（UI 按名字对齐表格行，不依赖行号）。
/// 把 worker 的底层日志改写到 stderr（只留作命令行排障）。
///
/// 这些日志是 BROM / DA / LUN / 十六进制地址之类的协议细节，普通用户看不懂，
/// 写进界面操作日志只会刷屏。界面需要的过程状态由 `rowStatus` / `progress` 事件
/// 和最终的成败结果给出；GUI 启动 CLI 时 stderr 会丢弃，不会显示给用户。
fn wire_mtk_log(worker: &mut kun_mtk::worker::MtkWorker) {
    worker.set_log_fn(std::sync::Arc::new(|level, msg| {
        eprintln!("[mtk/{level}] {msg}");
    }));
}

fn wire_mtk_hooks(worker: &mut kun_mtk::worker::MtkWorker, names: &[String]) {
    let total = names.len();
    let state = std::sync::Arc::new(std::sync::Mutex::new((0usize, 0usize))); // (当前行, 已完成数)
    let names_row = names.to_vec();
    let state_row = state.clone();
    worker.set_row_status_fn(Box::new(move |row, status| {
        let mut g = state_row.lock().unwrap_or_else(|p| p.into_inner());
        g.0 = row as usize;
        if status == "已写入" || status == "已读回" || status == "已擦除" || status == "失败" {
            g.1 = g.1.max(row as usize + 1);
        }
        let name = names_row.get(row as usize).cloned().unwrap_or_default();
        emit("rowStatus", json!({ "row": row, "name": name, "status": status }));
    }));
    let names_prog = names.to_vec();
    let state_prog = state.clone();
    worker.set_progress_fn(std::sync::Arc::new(move |done, total_bytes| {
        emit_progress(done, total_bytes);
        let g = state_prog.lock().unwrap_or_else(|p| p.into_inner());
        let label = names_prog.get(g.0).cloned().unwrap_or_default();
        let fraction = if total_bytes > 0 {
            done as f64 / total_bytes as f64
        } else {
            0.0
        };
        emit_total_progress(g.1, total, fraction, &label);
    }));
}

/// MTK 存储类型 + LUN → scatter 口径的 region 串（写作业 / 读回作业都靠它映射 DA 目标）。
///
/// 只覆盖读 GPT 会遇到的 LUN 0（eMMC 少数机型 GPT 在 BOOT1）；其余值按紧凑格式给全，
/// 防止 `region_to_target` 认不出来。
fn mtk_region_name(storage: kun_mtk::types::StorageType, lun: u32) -> String {
    use kun_mtk::types::StorageType;
    match storage {
        StorageType::Ufs => format!("UFS_LU{lun}"),
        StorageType::Emmc => match lun {
            0 => "EMMC_USER".to_string(),
            1 => "EMMC_BOOT_1".to_string(),
            2 => "EMMC_BOOT_2".to_string(),
            3 => "EMMC_RPMB".to_string(),
            4 => "EMMC_GP1".to_string(),
            5 => "EMMC_GP2".to_string(),
            6 => "EMMC_GP3".to_string(),
            7 => "EMMC_GP4".to_string(),
            _ => "EMMC_USER".to_string(),
        },
        StorageType::Sdmmc => "SDMMC_USER".to_string(),
        StorageType::Nand => "NAND".to_string(),
        StorageType::Nor => "NOR".to_string(),
        StorageType::None => String::new(),
    }
}

/// 把设备读回来的 GPT 原始数据解析成界面 `gpt` 事件的分区项。
///
/// 每项除了 EDL 共用的 `name/firstLba/lastLba`，还带 MTK 专用的 `addr/size/region` ——
/// 界面据此填充 `MTK_MAP`，勾选后就能直接生成读回 / 写入 / 擦除作业。
fn mtk_gpt_event_items(
    data: &[u8],
    region: &str,
) -> Result<(u32, Vec<serde_json::Value>), String> {
    let (header, entries) = kun_mtk::storage::parse_gpt(data)
        .map_err(|e| format!("GPT 解析失败：{}", e.message))?;
    let sector = header.sector_size as u64;
    let items = entries
        .iter()
        .filter(|e| !e.name.trim().is_empty())
        .map(|e| {
            json!({
                "name": e.name,
                "firstLba": e.first_lba,
                "lastLba": e.last_lba,
                "addr": e.offset_bytes(sector),
                "size": e.size_bytes(sector),
                "region": region,
            })
        })
        .collect();
    Ok((header.sector_size, items))
}

pub fn run_mtk(args: &[String]) -> i32 {
    // 订阅闸门：MTK 刷写会真实改写设备分区（scan/da/info 是只读，放行）。
    // 与 `run_edl` 同口径：**缺 --yes 时先让处理器报「确认」**，别用「需要订阅」盖掉它。
    // MTK 的破坏性子命令（flash/erase/write/format）本来就都要求 --yes，
    // 所以这里只在带了 --yes 时才查权益。
    if let Some(sub) = args.first().map(String::as_str) {
        // MTK 的破坏性子命令（flash/erase/write/format）都没有实现 --dry-run：
        // 以前带 --dry-run 就直接跳过订阅闸门，随后仍会真实刷写/擦除设备。
        if is_licensed_mtk_subcommand(sub)
            && has_flag(args, "yes")
            && !crate::ensure_licensed(&format!("mtk.{sub}"))
        {
            return LICENSE_EXIT_CODE;
        }
    }
    match args.first().map(String::as_str) {
        Some("scan") => {
            let devices = kun_mtk::device::scan_mtk_devices();
            let list: Vec<_> = devices
                .iter()
                .map(|d| {
                    json!({
                        "stage": kun_mtk::device::stage_name(d.stage),
                        "vid": format!("0x{:04X}", d.vid),
                        "pid": format!("0x{:04X}", d.pid),
                        "com": d.com_port,
                        "path": d.device_path,
                    })
                })
                .collect();
            emit("mtkDevices", json!({ "devices": list }));
            0
        }
        Some("da") => {
            let Some(path) = opt_string(args, "file") else {
                return error_exit("usage", "--file <MTK DA 文件> 必填");
            };
            match kun_mtk::da_file::parse_da_file(Path::new(&path)) {
                Ok(entries) => {
                    let list: Vec<_> = entries
                        .iter()
                        .map(|e| {
                            json!({
                                "hwCode": format!("0x{:04X}", e.hw_code),
                                "hwSubCode": format!("0x{:04X}", e.hw_sub_code),
                                "hwVersion": format!("0x{:04X}", e.hw_version),
                                "swVersion": format!("0x{:04X}", e.sw_version),
                                "pageSize": e.pagesize,
                                "v6": e.v6,
                            })
                        })
                        .collect();
                    emit("mtkDa", json!({ "file": path, "entries": list }));
                    0
                }
                Err(e) => error_exit("parse", e),
            }
        }
        Some("info") | Some("connect") => {
            let Some(port) = opt_string(args, "port") else {
                return error_exit("usage", "--port <COMx> 必填");
            };
            let mut worker = kun_mtk::worker::MtkWorker::new();
            worker.set_baud_rate(mtk_baud(args));
            worker.set_packet_delay_ms(mtk_packet_delay(args));
            wire_mtk_log(&mut worker);
            match worker.open_and_boot(&port, "", "") {
                Ok(hw) => {
                    emit(
                        "mtkInfo",
                        json!({
                            // 端口锁定后的真实口（自动跟口时可能已经不是命令行传进来的那个 COM）
                            "port": worker.locked_port(),
                            "hwCode": format!("0x{:04X}", hw),
                            "channel": "COM (usbser)",
                        }),
                    );
                    0
                }
                Err(e) => error_exit("transport", e),
            }
        }
        // ── 从设备读分区表（GPT，BROM → DA）──
        // 对应 LiteMtk / penumbra 的 `device_info().partitions`：DA 起来后从 LBA0 读 GPT，
        // 解析成 `{ name, firstLba, lastLba, addr, region }`，界面直接铺成可勾选分区表 ——
        // 没有 scatter 也能可视化自由读写分区。
        Some("read-gpt") | Some("partitions") => {
            let Some(port) = opt_string(args, "port") else {
                return error_exit("usage", "--port <COMx> 必填");
            };
            let Some(da) = opt_string(args, "da") else {
                return error_exit("usage", "--da <MTK DA 文件> 必填");
            };
            let preloader = opt_string(args, "preloader").unwrap_or_default();
            let lun = opt::<u32>(args, "lun").unwrap_or(0);
            let storage_code = match opt_string(args, "storage")
                .unwrap_or_default()
                .to_ascii_lowercase()
                .as_str()
            {
                "emmc" => kun_mtk::types::StorageType::Emmc as u32,
                "ufs" => kun_mtk::types::StorageType::Ufs as u32,
                _ => 0,
            };
            let mut worker = kun_mtk::worker::MtkWorker::new();
            worker.set_baud_rate(mtk_baud(args));
            worker.set_packet_delay_ms(mtk_packet_delay(args));
            wire_mtk_log(&mut worker);
            if let Err(e) = worker.open_and_boot(&port, &da, &preloader) {
                return error_exit("transport", e);
            }
            let (lun, _sector, data) = match worker.read_gpt(lun, 4096, storage_code) {
                Ok(v) => v,
                Err(e) => return error_exit("gpt", e),
            };
            let storage = worker
                .last_read_storage()
                .unwrap_or(kun_mtk::types::StorageType::None);
            let region = mtk_region_name(storage, lun);
            let (sector_size, list) = match mtk_gpt_event_items(&data, &region) {
                Ok(v) => v,
                Err(e) => return error_exit("gpt", e),
            };
            let count = list.len();
            if count == 0 {
                return error_exit("gpt", "设备分区表里没有读到任何分区（GPT 可能为空或存储类型不对）");
            }
            emit(
                "gpt",
                json!({
                    "lun": lun,
                    "sectorSize": sector_size,
                    "partitions": list,
                }),
            );
            emit(
                "mtkStorage",
                json!({
                    "storage": storage.name(),
                    "lun": lun,
                    "partitions": count,
                }),
            );
            emit_log(&format!(
                "已读取设备分区表：{count} 个分区（{}，扇区 {sector_size} 字节）",
                storage.name()
            ));
            if let Some(path) = opt_string(args, "output") {
                if let Err(e) = std::fs::write(&path, &data) {
                    emit_log(&format!("GPT 原始数据写入失败：{e}"));
                } else {
                    emit_log(&format!("GPT 原始数据已写入 {path}"));
                }
            }
            // 与其他 MTK 动作一致：读完后让设备退出 DA 回到系统，避免停在 DA 模式下一次连不上。
            let _ = worker.shutdown_device();
            0
        }
        Some("flash") => {
            let Some(port) = opt_string(args, "port") else {
                return error_exit("usage", "--port <COMx> 必填");
            };
            let Some(da) = opt_string(args, "da") else {
                return error_exit("usage", "--da <MTK DA 文件> 必填");
            };
            let Some(jobs_path) = opt_string(args, "jobs") else {
                return error_exit("usage", "--jobs <作业 JSON 文件> 必填");
            };
            if !has_flag(args, "yes") {
                return error_exit("confirm", "刷写类命令必须显式加 --yes");
            }
            let text = match std::fs::read_to_string(&jobs_path) {
                Ok(v) => v,
                Err(e) => return error_exit("io", e),
            };
            let doc: serde_json::Value = match serde_json::from_str(&text) {
                Ok(v) => v,
                Err(e) => return error_exit("parse", e),
            };
            let Some(arr) = doc.as_array() else {
                return error_exit("parse", "作业文件必须是 JSON 数组");
            };
            let mut jobs = Vec::new();
            for (i, item) in arr.iter().enumerate() {
                let name = item.get("name").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
                let file_path = item.get("file_path").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
                let addr = item.get("addr").and_then(serde_json::Value::as_u64).unwrap_or(0);
                let size = item.get("size").and_then(serde_json::Value::as_u64).unwrap_or(0);
                let region = item.get("region").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
                jobs.push(kun_mtk::worker::MtkJob {
                    row: i as i32,
                    name,
                    file_path,
                    addr,
                    size,
                    storage: kun_mtk::types::StorageType::from_name(&region),
                    region,
                });
            }
            let preloader = opt_string(args, "preloader").unwrap_or_default();
            let mut worker = kun_mtk::worker::MtkWorker::new();
            worker.set_baud_rate(mtk_baud(args));
            worker.set_packet_delay_ms(mtk_packet_delay(args));
            wire_mtk_log(&mut worker);
            let names: Vec<String> = jobs.iter().map(|j| j.name.clone()).collect();
            wire_mtk_hooks(&mut worker, &names);
            if let Err(e) = worker.open_and_boot(&port, &da, &preloader) {
                return error_exit("transport", e);
            }
            match worker.write_jobs(&jobs) {
                Ok(n) => {
                    let _ = worker.shutdown_device();
                    emit("mtkFlash", json!({ "port": worker.locked_port(), "written": n, "jobs": jobs.len() }));
                    0
                }
                Err(e) => error_exit("flash", e),
            }
        }
        // ── 读回分区（可视化刷写 · readback）──
        // 读回不修改设备，不需要 --yes；jobs 里不带 file_path，目标路径统一 = --out/<name>.img。
        Some("read") => {
            let Some(port) = opt_string(args, "port") else {
                return error_exit("usage", "--port <COMx> 必填");
            };
            let Some(da) = opt_string(args, "da") else {
                return error_exit("usage", "--da <MTK DA 文件> 必填");
            };
            let Some(jobs_path) = opt_string(args, "jobs") else {
                return error_exit("usage", "--jobs <作业 JSON 文件> 必填");
            };
            let out_dir = opt_string(args, "out").unwrap_or_default();
            if out_dir.is_empty() {
                return error_exit("usage", "--out <读回目录> 必填");
            }
            let text = match std::fs::read_to_string(&jobs_path) {
                Ok(v) => v,
                Err(e) => return error_exit("io", e),
            };
            let doc: serde_json::Value = match serde_json::from_str(&text) {
                Ok(v) => v,
                Err(e) => return error_exit("parse", e),
            };
            let Some(arr) = doc.as_array() else {
                return error_exit("parse", "作业文件必须是 JSON 数组");
            };
            if let Err(e) = std::fs::create_dir_all(&out_dir) {
                return error_exit("io", format!("无法创建读回目录 {}：{e}", out_dir));
            }
            let mut jobs = Vec::new();
            for (i, item) in arr.iter().enumerate() {
                let name = item.get("name").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
                let addr = item.get("addr").and_then(serde_json::Value::as_u64).unwrap_or(0);
                let size = item.get("size").and_then(serde_json::Value::as_u64).unwrap_or(0);
                let region = item.get("region").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
                if name.is_empty() || addr == 0 || size == 0 {
                    return error_exit(
                        "usage",
                        &format!("第 {} 个作业缺 name/addr/size（addr={addr}, size={size}）", i + 1),
                    );
                }
                let file_path = Path::new(&out_dir).join(format!("{name}.img")).to_string_lossy().into_owned();
                jobs.push(kun_mtk::worker::MtkJob {
                    row: i as i32,
                    name,
                    file_path,
                    addr,
                    size,
                    storage: kun_mtk::types::StorageType::from_name(&region),
                    region,
                });
            }
            if jobs.is_empty() {
                return error_exit("usage", "作业清单为空");
            }
            let preloader = opt_string(args, "preloader").unwrap_or_default();
            let mut worker = kun_mtk::worker::MtkWorker::new();
            worker.set_baud_rate(mtk_baud(args));
            worker.set_packet_delay_ms(mtk_packet_delay(args));
            wire_mtk_log(&mut worker);
            let names: Vec<String> = jobs.iter().map(|j| j.name.clone()).collect();
            wire_mtk_hooks(&mut worker, &names);
            if let Err(e) = worker.open_and_boot(&port, &da, &preloader) {
                return error_exit("transport", e);
            }
            match worker.read_jobs(&jobs) {
                Ok(n) => {
                    let _ = worker.shutdown_device();
                    emit("mtkRead", json!({ "port": worker.locked_port(), "read": n, "jobs": jobs.len(), "out": out_dir }));
                    0
                }
                Err(e) => error_exit("read", e),
            }
        }
        // ── 擦除分区（DA FORMAT，不可回滚）──
        Some("erase") => {
            let Some(port) = opt_string(args, "port") else {
                return error_exit("usage", "--port <COMx> 必填");
            };
            let Some(da) = opt_string(args, "da") else {
                return error_exit("usage", "--da <MTK DA 文件> 必填");
            };
            let Some(jobs_path) = opt_string(args, "jobs") else {
                return error_exit("usage", "--jobs <作业 JSON 文件> 必填");
            };
            if !has_flag(args, "yes") {
                return error_exit("confirm", "擦除类命令必须显式加 --yes");
            }
            let text = match std::fs::read_to_string(&jobs_path) {
                Ok(v) => v,
                Err(e) => return error_exit("io", e),
            };
            let doc: serde_json::Value = match serde_json::from_str(&text) {
                Ok(v) => v,
                Err(e) => return error_exit("parse", e),
            };
            let Some(arr) = doc.as_array() else {
                return error_exit("parse", "作业文件必须是 JSON 数组");
            };
            let mut jobs = Vec::new();
            for (i, item) in arr.iter().enumerate() {
                let name = item.get("name").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
                let addr = item.get("addr").and_then(serde_json::Value::as_u64).unwrap_or(0);
                let size = item.get("size").and_then(serde_json::Value::as_u64).unwrap_or(0);
                let region = item.get("region").and_then(serde_json::Value::as_str).unwrap_or("").to_string();
                if name.is_empty() || addr == 0 || size == 0 {
                    return error_exit(
                        "usage",
                        &format!("第 {} 个作业缺 name/addr/size（addr={addr}, size={size}）", i + 1),
                    );
                }
                jobs.push(kun_mtk::worker::MtkJob {
                    row: i as i32,
                    name,
                    file_path: String::new(),
                    addr,
                    size,
                    storage: kun_mtk::types::StorageType::from_name(&region),
                    region,
                });
            }
            if jobs.is_empty() {
                return error_exit("usage", "作业清单为空");
            }
            let preloader = opt_string(args, "preloader").unwrap_or_default();
            let mut worker = kun_mtk::worker::MtkWorker::new();
            worker.set_baud_rate(mtk_baud(args));
            worker.set_packet_delay_ms(mtk_packet_delay(args));
            wire_mtk_log(&mut worker);
            let names: Vec<String> = jobs.iter().map(|j| j.name.clone()).collect();
            wire_mtk_hooks(&mut worker, &names);
            if let Err(e) = worker.open_and_boot(&port, &da, &preloader) {
                return error_exit("transport", e);
            }
            match worker.format_jobs(&jobs) {
                Ok(n) => {
                    let _ = worker.shutdown_device();
                    emit("mtkErase", json!({ "port": worker.locked_port(), "erased": n, "jobs": jobs.len() }));
                    0
                }
                Err(e) => error_exit("erase", e),
            }
        }
        Some("gpt-parse") => {
            let Some(path) = opt_string(args, "file") else {
                return error_exit("usage", "--file <GPT 二进制> 必填");
            };
            let storage = match opt_string(args, "storage").unwrap_or_default().to_ascii_lowercase().as_str() {
                "emmc" => kun_mtk::storage::StorageKind::Emmc,
                "ufs" => kun_mtk::storage::StorageKind::Ufs,
                "" => kun_mtk::storage::StorageKind::Unknown,
                other => {
                    return error_exit("usage", &format!("未知 --storage {other}（可选 emmc / ufs）"))
                }
            };
            let data = match std::fs::read(&path) {
                Ok(d) => d,
                Err(e) => return error_exit("io", e),
            };
            // 🔴 用高层入口 `parse_gpt`：它会自己判断文件是「完整 dump」
            //    （GPT 头在第二个扇区）还是「只含头」（头在开头）。
            //    写死按偏移 0 读的话，从设备读出来的 dump 会读错位置。
            let (header, entries) = match kun_mtk::storage::parse_gpt(&data) {
                Ok(v) => v,
                Err(e) => return error_exit("parse", e),
            };
            let parts = kun_mtk::storage::partition_from_gpt(&storage, &entries, &header, None, false);
            let list: Vec<_> = parts
                .iter()
                .map(|p| {
                    json!({
                        "name": p.name,
                        "address": p.address,
                        "size": p.size,
                        "kind": format!("{:?}", p.kind),
                    })
                })
                .collect();
            emit(
                "gptParse",
                json!({
                    "file": path,
                    "storage": format!("{storage:?}"),
                    "sectorSize": header.sector_size,
                    "partitions": list,
                }),
            );
            0
        }
        // ── A/B 槽位信息（bootctrl）──
        Some("bootctrl") => {
            let Some(path) = opt_string(args, "file") else {
                return error_exit("usage", "--file <bootctrl 分区镜像> 必填");
            };
            let data = match std::fs::read(&path) {
                Ok(d) => d,
                Err(e) => return error_exit("io", e),
            };
            let Some(bc) = kun_mtk::boot_control::BootControl::parse(&data) else {
                return error_exit(
                    "parse",
                    "这不是有效的 bootctrl（magic 不符）—— 该设备可能不是 A/B 双槽机型",
                );
            };
            let marker_slot = kun_mtk::boot_control::BootControl::active_slot_from_data(&data);
            let slot_json = |slot: kun_mtk::boot_control::Slot| {
                let m = bc.slot(slot);
                json!({
                    "priority": m.priority,
                    "triesRemaining": m.tries_remaining,
                    "successfulBoot": m.successful_boot,
                    "verityCorrupted": m.verity_corrupted,
                })
            };
            emit(
                "bootctrl",
                json!({
                    "file": path,
                    "slotCount": bc.slot_count,
                    "slotA": slot_json(kun_mtk::boot_control::Slot::A),
                    "slotB": slot_json(kun_mtk::boot_control::Slot::B),
                    "activeByPriority": match bc.active_slot() {
                        kun_mtk::boot_control::Slot::A => "A",
                        kun_mtk::boot_control::Slot::B => "B",
                    },
                    "activeByMarker": marker_slot.map(|s| match s {
                        kun_mtk::boot_control::Slot::A => "A",
                        kun_mtk::boot_control::Slot::B => "B",
                    }),
                }),
            );
            0
        }
        // ── 安全配置状态（seccfg，只读）──
        Some("seccfg") => {
            let Some(path) = opt_string(args, "file") else {
                return error_exit("usage", "--file <seccfg 分区镜像> 必填");
            };
            let data = match std::fs::read(&path) {
                Ok(d) => d,
                Err(e) => return error_exit("io", e),
            };
            let cfg = match kun_mtk::boot_control::SecCfg::parse(&data) {
                Ok(c) => c,
                Err(e) => return error_exit("parse", e),
            };
            let lock_text = |s: kun_mtk::boot_control::LockState| match s {
                kun_mtk::boot_control::LockState::Lock => "locked",
                kun_mtk::boot_control::LockState::Unlock => "unlocked",
            };
            emit(
                "seccfg",
                json!({
                    "file": path,
                    "version": cfg.version,
                    "algo": cfg.algo.map(|a| a.name()),
                    "lockState": lock_text(cfg.lock_state),
                    "criticalLockState": lock_text(cfg.critical_lock_state),
                    "sbootRuntime": cfg.sboot_runtime,
                    // 哈希本身是设备密钥材料，**不进日志**（只报有无）
                    "hasEncHash": cfg.enc_hash.iter().any(|b| *b != 0),
                }),
            );
            0
        }
        // ── RPMB 帧解析（只读）──
        Some("rpmb") => {
            let Some(path) = opt_string(args, "file") else {
                return error_exit("usage", "--file <RPMB 帧镜像> 必填");
            };
            let data = match std::fs::read(&path) {
                Ok(d) => d,
                Err(e) => return error_exit("io", e),
            };
            if data.len() < kun_mtk::crypto::RPMB_FRAME_SIZE {
                return error_exit("parse", "RPMB 帧数据不足 512 字节");
            }
            let frame = match kun_mtk::crypto::RpmbFrame::parse(&data) {
                Ok(f) => f,
                Err(e) => return error_exit("parse", e),
            };
            emit(
                "rpmb",
                json!({
                    "file": path,
                    "blockCount": frame.block_count,
                    "result": frame.result,
                    "resultText": frame.result_text(),
                    "ok": frame.is_ok(),
                    "writeCount": frame.write_count,
                    "address": frame.address,
                }),
            );
            0
        }
        // ── scatter → 高通 rawprogram.xml（死机救砖 / Easy JTAG 类工具用，只生成文本）──
        Some("scatter-xml") => {
            let Some(path) = opt_string(args, "file") else {
                return error_exit("usage", "--file <scatter.txt|scatter.xml> 必填");
            };
            let scatter_path = std::path::Path::new(&path);
            let out_path = opt_string(args, "out").map(std::path::PathBuf::from).unwrap_or_else(|| {
                scatter_path
                    .parent()
                    .unwrap_or_else(|| std::path::Path::new("."))
                    .join("rawprogram.xml")
            });
            match kun_mtk::scatter_xml::convert_scatter_file(scatter_path, &out_path) {
                Ok(count) => {
                    emit(
                        "scatterXml",
                        json!({
                            "file": path,
                            "out": out_path.to_string_lossy(),
                            "programs": count,
                        }),
                    );
                    0
                }
                Err(e) => error_exit("scatter", e),
            }
        }
        _ => {
            eprintln!("用法：kunclient-cli mtk scan | da --file <DA> | info --port <COMx> | flash --port <COMx> --da <DA> --jobs <jobs.json> [--preloader <file>] --yes");
            eprintln!("读分区表：mtk read-gpt --port <COMx> --da <DA> [--preloader <file>] [--lun N] [--storage ufs|emmc] [--output gpt.bin]");
            eprintln!("读回/擦除：mtk read --port <COMx> --da <DA> --jobs <jobs.json> --out <目录> [--preloader <file>] | mtk erase --port <COMx> --da <DA> --jobs <jobs.json> [--preloader <file>] --yes");
            eprintln!("只读解析：mtk gpt-parse --file <GPT镜像> [--storage emmc|ufs] | mtk bootctrl --file <镜像> | mtk seccfg --file <镜像> | mtk rpmb --file <镜像>");
            eprintln!("          mtk scatter-xml --file <scatter> [--out rawprogram.xml]   # MTK scatter → 高通 rawprogram.xml");
            64
        }
    }
}

fn super_merge_partition_list(
    images: &[kun_storage::dynamicsuper::DynamicSuperImage],
) -> Vec<serde_json::Value> {
    images
        .iter()
        .map(|i| {
            json!({
                "name": i.partition_name,
                "source": i.source_path,
                "expandedBytes": i.expanded_size,
                "allocatedBytes": i.allocated_size,
                "sparse": i.sparse,
                "extents": i.extents.len(),
            })
        })
        .collect()
}

/// 欧加散包 super 合并：`--def` 显式选择，或自动发现唯一的 `super_def*.json`。
fn run_oplus_super_merge(
    args: &[String],
    dir: &str,
    out: &str,
    dry_run: bool,
    explicit_def: Option<&str>,
) -> i32 {
    let definition = match kun_storage::oplus_super::select_definition(Path::new(dir), explicit_def) {
        Ok(v) => v,
        Err(e) => {
            let kind = if e.kind == kun_core::ErrorKind::NotFound {
                "notfound"
            } else {
                "plan"
            };
            return error_exit(kind, e.message);
        }
    };
    emit(
        "log",
        json!({ "message": format!("super_def：{}", definition.display()) }),
    );
    let plan = match kun_storage::oplus_super::create(&definition) {
        Ok(v) => v,
        Err(e) => return error_exit("plan", e.message),
    };
    let list = super_merge_partition_list(&plan.dynamic.images);
    emit(
        "superMerge",
        json!({
            "mode": "oplus-loose",
            "directory": dir,
            "definition": plan.dynamic.definition_path,
            "metadata": if plan.dynamic.metadata_path.is_empty() {
                serde_json::Value::Null
            } else {
                json!(plan.dynamic.metadata_path)
            },
            "metadataCreated": plan.metadata_created,
            "metadataBytes": plan.dynamic.metadata_image.len(),
            "metadataMaxSize": plan.metadata_max_size,
            "blockDeviceBytes": plan.dynamic.block_device_size,
            "logicalBlockSize": plan.logical_block_size,
            "totalWriteBytes": plan.dynamic.total_write_bytes(),
            "slotCount": plan.dynamic.metadata_slot_count,
            "version": format!("{}.{}", plan.dynamic.metadata_major_version, plan.dynamic.metadata_minor_version),
            "virtualAb": plan.virtual_ab,
            "groups": &plan.groups,
            "imageName": plan.image_name,
            "partitions": list,
            "dryRun": dry_run,
            "out": out,
        }),
    );
    if dry_run {
        return 0;
    }
    if !has_flag(args, "yes") {
        return error_exit(
            "confirm",
            format!(
                "将写出 {} 字节的 super.img 到 {out}，请显式加 --yes",
                plan.dynamic.block_device_size
            ),
        );
    }
    match plan.write_super_image(Path::new(out), |done, total, name| {
        emit("progress", json!({ "done": done, "total": total, "name": name }));
    }) {
        Ok(bytes) => {
            emit(
                "superMergeDone",
                json!({ "out": out, "bytes": bytes, "partitions": plan.dynamic.images.len() }),
            );
            0
        }
        Err(e) => error_exit("write", e.message),
    }
}

/// 原有 MTK 包 super 合并流程（rawprogram XML + META/super_def + super_meta blob）。
fn run_legacy_super_merge(
    args: &[String],
    plan: &kun_storage::dynamicsuper::DynamicSuperPlan,
    directory: &str,
    out: &str,
    dry_run: bool,
) -> i32 {
    let list = super_merge_partition_list(&plan.images);
    emit(
        "superMerge",
        json!({
            "mode": "pack",
            "directory": directory,
            "definition": plan.definition_path,
            "metadataBytes": plan.metadata_image.len(),
            "blockDeviceBytes": plan.block_device_size,
            "totalWriteBytes": plan.total_write_bytes(),
            "slotCount": plan.metadata_slot_count,
            "version": format!("{}.{}", plan.metadata_major_version, plan.metadata_minor_version),
            "partitions": list,
            "dryRun": dry_run,
            "out": out,
        }),
    );
    if dry_run {
        return 0;
    }
    if !has_flag(args, "yes") {
        return error_exit(
            "confirm",
            format!(
                "将写出 {} 字节的 super.img 到 {out}，请显式加 --yes",
                plan.block_device_size
            ),
        );
    }
    match kun_storage::dynamicsuper::write_super_image(plan, Path::new(out), |done, total, name| {
        emit("progress", json!({ "done": done, "total": total, "name": name }));
    }) {
        Ok(bytes) => {
            emit(
                "superMergeDone",
                json!({ "out": out, "bytes": bytes, "partitions": plan.images.len() }),
            );
            0
        }
        Err(e) => error_exit("write", e.message),
    }
}

fn rom_entry_json(entry: &kun_storage::rom_package::MetaSuperEntry) -> serde_json::Value {
    json!({
        "root": entry.root.to_string_lossy(),
        "config": entry.config_path.to_string_lossy(),
        "configRel": entry.config_rel(),
        "manifest": entry.manifest_rel(),
        "nvId": entry.nv_id,
        "model": entry.model_name,
        "displayId": entry.display_id,
        "pipelineKey": entry.pipeline_key,
    })
}

fn rom_plan_json(
    entry: &kun_storage::rom_package::MetaSuperEntry,
    plan: &kun_storage::oplus_super::OplusSuperPlan,
    out: &Path,
    dry_run: bool,
) -> serde_json::Value {
    let partitions: Vec<serde_json::Value> = plan
        .dynamic
        .images
        .iter()
        .map(|image| {
            json!({
                "name": image.partition_name,
                "source": image.source_path,
                "bytes": image.expanded_size,
                "allocatedBytes": image.allocated_size,
                "sparse": image.sparse,
                "extents": image.extents.len(),
            })
        })
        .collect();
    let mut payload = rom_entry_json(entry);
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("dryRun".into(), json!(dry_run));
        obj.insert("out".into(), json!(out.to_string_lossy()));
        obj.insert("deviceSize".into(), json!(plan.dynamic.block_device_size));
        obj.insert("metadataBytes".into(), json!(plan.dynamic.metadata_image.len()));
        obj.insert("metadataSlots".into(), json!(plan.dynamic.metadata_slot_count));
        obj.insert("metadataCreated".into(), json!(plan.metadata_created));
        obj.insert("logicalBlockSize".into(), json!(plan.logical_block_size));
        obj.insert("virtualAb".into(), json!(plan.virtual_ab));
        obj.insert("groups".into(), json!(plan.groups));
        obj.insert("partitions".into(), json!(partitions));
    }
    payload
}

fn storage_rom_scan(args: &[String]) -> i32 {
    let Some(dir) = opt_string(args, "dir") else {
        return error_exit("usage", "--dir <官方 ROM 解压后的根目录> 必填");
    };
    let explicit = opt_string(args, "def").filter(|s| !s.trim().is_empty());
    match kun_storage::rom_package::scan_meta_super(Path::new(&dir), explicit.as_deref()) {
        Ok(entry) => {
            emit("romScan", rom_entry_json(&entry));
            if !entry.model_name.is_empty() {
                emit_log(&format!(
                    "已识别 ROM：{}（NV {}）→ {}",
                    entry.model_name,
                    entry.nv_id,
                    entry.config_rel()
                ));
            } else {
                emit_log(&format!("已选择 Meta Super 配置：{}", entry.config_rel()));
            }
            0
        }
        Err(e) => error_exit("scan", e),
    }
}

fn storage_rom_build(args: &[String]) -> i32 {
    let Some(dir) = opt_string(args, "dir") else {
        return error_exit("usage", "--dir <官方 ROM 解压后的根目录> 必填");
    };
    let explicit = opt_string(args, "def").filter(|s| !s.trim().is_empty());
    let entry = match kun_storage::rom_package::scan_meta_super(Path::new(&dir), explicit.as_deref()) {
        Ok(entry) => entry,
        Err(e) => return error_exit("scan", e),
    };
    emit("romScan", rom_entry_json(&entry));
    let plan = match kun_storage::oplus_super::create(&entry.config_path) {
        Ok(plan) => plan,
        Err(e) => return error_exit("plan", e),
    };
    let dry_run = has_flag(args, "dry-run");
    let out_text = opt_string(args, "out")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let out = match out_text {
        Some(text) => std::path::PathBuf::from(text),
        None => entry.root.join("ROM_OUT").join("super.img"),
    };
    let plan_json = rom_plan_json(&entry, &plan, &out, dry_run);
    emit("romPlan", plan_json.clone());
    if dry_run {
        emit_log(&format!(
            "预检通过：{} 个分区将写入 {} 字节的 raw super.img（未写盘）",
            plan.dynamic.images.len(),
            plan.dynamic.block_device_size
        ));
        return 0;
    }
    if !has_flag(args, "yes") {
        return error_exit(
            "confirm",
            format!(
                "将写出 {} 字节的 super.img 到 {}（未加 --yes 不写盘）",
                plan.dynamic.block_device_size,
                out.display()
            ),
        );
    }
    let overwrite = has_flag(args, "overwrite");
    if out.exists() && !overwrite {
        return error_exit(
            "exists",
            format!(
                "输出文件已存在：{}（请更换 --out，或显式加 --overwrite）",
                out.display()
            ),
        );
    }
    if let Some(parent) = out.parent() {
        if !parent.as_os_str().is_empty() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                return error_exit(
                    "io",
                    format!("创建输出目录失败 {}：{e}", parent.display()),
                );
            }
        }
    }
    let file_name = out
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("super.img");
    let temporary = out.with_file_name(format!(".{file_name}.{}.part", std::process::id()));
    let _ = std::fs::remove_file(&temporary);
    emit_log(&format!(
        "正在生成 super.img：{} 个分区 → {}",
        plan.dynamic.images.len(),
        out.display()
    ));
    let result = plan.write_super_image(&temporary, |done, total, _name| {
        emit_progress(done, total);
    });
    let bytes = match result {
        Ok(bytes) => bytes,
        Err(e) => {
            let _ = std::fs::remove_file(&temporary);
            return error_exit("write", e);
        }
    };
    if out.exists() {
        // write_super_image 已完整写完临时文件；只有覆盖模式且旧文件移除成功才替换。
        if let Err(e) = std::fs::remove_file(&out) {
            let _ = std::fs::remove_file(&temporary);
            return error_exit("io", format!("移除旧输出失败 {}：{e}", out.display()));
        }
    }
    if let Err(e) = std::fs::rename(&temporary, &out) {
        let _ = std::fs::remove_file(&temporary);
        return error_exit("io", format!("保存 super.img 失败 {}：{e}", out.display()));
    }
    emit(
        "romBuildDone",
        json!({
            "out": out.to_string_lossy(),
            "bytes": bytes,
            "partitions": plan.dynamic.images.len(),
            "metadataCreated": plan.metadata_created,
        }),
    );
    emit_log(&format!(
        "Meta Super 生成完成：{}（{} 字节，{} 个分区）",
        out.display(),
        bytes,
        plan.dynamic.images.len()
    ));
    0
}

pub fn run_storage(args: &[String]) -> i32 {
    match args.first().map(String::as_str) {
        Some("gpt") => {
            let Some(path) = opt_string(args, "file") else {
                return error_exit("usage", "--file <GPT 二进制> 必填");
            };
            let sector_size = args
                .iter()
                .position(|a| a == "--sector-size")
                .and_then(|i| args.get(i + 1))
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(4096);
            let lun = args
                .iter()
                .position(|a| a == "--lun")
                .and_then(|i| args.get(i + 1))
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(0);
            match std::fs::read(&path) {
                Ok(data) => match kun_storage::gpt::parse_gpt(&data, sector_size, lun) {
                    Ok(parts) => {
                        let list: Vec<_> = parts
                            .iter()
                            .map(|p| json!({ "name": p.name, "firstLba": p.first_lba, "lastLba": p.last_lba, "lun": p.lun }))
                            .collect();
                        emit("gpt", json!({ "file": path, "lun": lun, "partitions": list }));
                        0
                    }
                    Err(e) => error_exit("parse", e),
                },
                Err(e) => error_exit("io", e),
            }
        }
        // ── 存储层解析（kun-mtk::storage）──
        //
        // 与上面的 `gpt` 命令的区别：`gpt` 走 kun-storage 的通用解析器，
        // 这里走 MTK 专用的存储模型（eMMC 三地址空间 / UFS 各 LU 独立寻址），
        // 并给出「这个分区在哪种存储的哪个空间里」的信息。
        Some("payload") => {
            let Some(path) = opt_string(args, "file") else {
                return error_exit("usage", "--file <payload.bin> 必填");
            };
            match kun_storage::payload::inspect(&path) {
                Ok(info) => {
                    // 2027-01-01：`Payload 提取` 独立小窗要列出真实分区清单（名称 / 大小 / 数据段数）
                    // 并逐项勾选，不能只给「分区数量」让界面写死假数据。
                    // `partitions` 仍保留为数量（旧调用方 / 旧脚本兼容），新增 `list` 明细。
                    let list: Vec<_> = info
                        .partitions
                        .iter()
                        .map(|p| {
                            json!({
                                "name": p.name,
                                "size": p.size,
                                "dataBytes": p.data_bytes,
                                "operations": p.operation_count,
                            })
                        })
                        .collect();
                    emit(
                        "payload",
                        json!({
                            "file": path,
                            "fileSize": info.file_size,
                            "manifestSize": info.manifest_size,
                            "dataOffset": info.data_offset,
                            "partitions": info.partitions.len(),
                            "list": list,
                        }),
                    );
                    0
                }
                Err(e) => error_exit("parse", e),
            }
        }
        Some("payload-extract") => {
            let Some(path) = opt_string(args, "file") else {
                return error_exit("usage", "--file <payload.bin> 必填");
            };
            let Some(out) = opt_string(args, "out") else {
                return error_exit("usage", "--out <输出目录> 必填");
            };
            if !has_flag(args, "yes") {
                return error_exit("confirm", "提取会写磁盘：请显式加 --yes");
            }
            let partitions: Vec<String> = opt_string(args, "partitions")
                .unwrap_or_default()
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
            let progress_cb = |pct: u32, name: &str| {
                emit("progress", json!({ "done": pct as u64, "total": 100u64, "name": name }));
            };
            match kun_storage::payload::extract(&path, &out, &partitions, Some(&progress_cb), None) {
                Ok(files) => {
                    emit("payloadExtract", json!({ "out": out, "files": files }));
                    0
                }
                Err(e) => error_exit("extract", e),
            }
        }
        Some("ocdt-generate") => {
            let model = opt_string(args, "model").unwrap_or_default().trim().to_string();
            let out = opt_string(args, "out").unwrap_or_default();
            if out.is_empty() {
                return error_exit("usage", "--out <输出文件> 必填");
            }
            let platform = match opt_string(args, "platform") {
                Some(p) if !p.trim().is_empty() => match kun_storage::ocdt::parse_platform(&p) {
                    Some(v) => v,
                    None => return error_exit("usage", format!("不支持的平台：{p}")),
                },
                _ => kun_storage::ocdt::parse_platform(&model)
                    .unwrap_or(kun_storage::ocdt::OcdtPlatform::Qualcomm128Kb),
            };
            let project = match opt_string(args, "project") {
                Some(p) if !p.trim().is_empty() => match p.trim().parse::<i32>() {
                    Ok(n) if (1..=65535).contains(&n) => n,
                    _ => return error_exit("usage", "项目号必须是 1 ~ 65535 的数字"),
                },
                _ => match kun_storage::ocdt::try_get_project_id(&model) {
                    Some(n) => n,
                    None => {
                        return error_exit(
                            "usage",
                            "--project <1~65535> 必填，或使用内置机型代码（--model）自动带出",
                        )
                    }
                },
            };
            let variant = match opt_string(args, "variant") {
                Some(v) if !v.trim().is_empty() && !v.trim().eq_ignore_ascii_case("auto") => {
                    match kun_storage::ocdt::parse_variant(&v) {
                        Some(x) => x,
                        None => return error_exit("usage", format!("不支持的变体：{v}")),
                    }
                }
                _ => kun_storage::ocdt::recommended_variant(&model),
            };
            let osig_path = opt_string(args, "osig").unwrap_or_default();
            let osig_bytes = if osig_path.trim().is_empty() {
                None
            } else {
                match std::fs::read(osig_path.trim()) {
                    Ok(bytes) => Some(bytes),
                    Err(e) => return error_exit("io", format!("无法读取 OSIG 备份镜像：{e}")),
                }
            };
            let model_arg = if model.is_empty() { None } else { Some(model.as_str()) };
            match kun_storage::ocdt::generate(
                platform,
                project,
                variant,
                Path::new(&out),
                model_arg,
                osig_bytes.as_deref(),
            ) {
                Ok(()) => {
                    let model_name = kun_storage::device_codes::oplus_model_name(&model).unwrap_or("");
                    emit("ocdt", json!({
                        "out": out,
                        "model": model,
                        "modelName": model_name,
                        "projectId": project,
                        "platform": kun_storage::ocdt::platform_key(platform),
                        "variant": kun_storage::ocdt::variant_key(variant),
                    }));
                    0
                }
                Err(e) => error_exit("generate", e),
            }
        }
        Some("ocdt-analyze") => {
            let Some(path) = opt_string(args, "file") else {
                return error_exit("usage", "--file <ocdt.bin> 必填");
            };
            emit("ocdtAnalyze", json!({ "file": path, "report": kun_storage::ocdt::analyze(Path::new(&path)) }));
            0
        }
        Some("sparse") => {
            let Some(path) = opt_string(args, "file") else {
                return error_exit("usage", "--file <sparse.img> 必填");
            };
            match kun_storage::sparse::inspect(&path) {
                Ok(info) => {
                    emit(
                        "sparse",
                        json!({
                            "file": path,
                            "blockSize": info.block_size,
                            "totalBlocks": info.total_blocks,
                            "extents": info.extents.len(),
                            "expandedSize": info.expanded_size(),
                        }),
                    );
                    0
                }
                Err(e) => error_exit("parse", e),
            }
        }
        Some("rawprogram") => {
            let Some(dir) = opt_string(args, "dir") else {
                return error_exit("usage", "--dir <固件目录> 必填");
            };
            let discovered = match kun_storage::rawprogram::discover(&dir) {
                Ok(v) => v,
                Err(e) => return error_exit("io", e),
            };
            match kun_storage::rawprogram::parse(&discovered.paths) {
                Ok(plan) => {
                    let report = kun_storage::rawprogram::inspect(&plan, 4096);
                    emit(
                        "rawprogram",
                        json!({
                            "directory": discovered.used_directory,
                            "files": discovered.paths.len(),
                            "entries": plan.entries.len(),
                            "eraseOnly": plan.erase_only_entries.len(),
                            "warnings": plan.warnings,
                            "details": report.details,
                            "errors": report.errors,
                        }),
                    );
                    if report.is_ok() { 0 } else { 2 }
                }
                Err(e) => error_exit("parse", e),
            }
        }
        // ── simg2img：Android sparse → raw ──────────────────────────────────
        // ── super-merge：按 super_def 把动态分区合并成 super.img（纯 Rust，等价 lpmake）──
        // 支持两种口径：
        //   · 原有 MTK 包（rawprogram*.xml + META/super_def*.json + super_meta.*.raw）；
        //   · 欧加散包（欧加解包目录，仅 META/super_def*.json + 分区镜像，可选 super_meta；
        //     没有 blob 时按 JSON 现场生成 LP 元数据；多个 super_def 用 --def 显式选择）。
        Some("super-merge") | Some("merge-super") => {
            let Some(dir) = opt_string(args, "dir") else {
                return error_exit("usage", "--dir <固件目录> 必填");
            };
            let out = opt_string(args, "out").unwrap_or_else(|| format!("{dir}/super.img"));
            let dry_run = has_flag(args, "dry-run");
            let explicit_def = opt_string(args, "def");

            // 显式 --def：直接按欧加散包语义解析（不做 NV 猜测）。
            if let Some(def) = explicit_def.as_deref() {
                return run_oplus_super_merge(args, &dir, &out, dry_run, Some(def));
            }

            // 原有 MTK 流程（rawprogram XML + META/super_def + super_meta blob）优先；
            // 旧流程不适用（没有 rawprogram / 没找到旧口径 super_def / 旧计划失败）时回退欧加散包。
            let legacy = kun_storage::rawprogram::discover(&dir)
                .ok()
                .and_then(|discovered| {
                    let xml = discovered.paths.first().cloned()?;
                    kun_storage::dynamicsuper::discover(Path::new(&xml))
                        .ok()
                        .map(|definition| (discovered, xml, definition))
                });
            if let Some((discovered, program_xml, definition)) = legacy {
                match kun_storage::dynamicsuper::create(Path::new(&program_xml), &definition) {
                    Ok(plan) => {
                        emit(
                            "log",
                            json!({ "message": format!("super_def：{}", definition.display()) }),
                        );
                        return run_legacy_super_merge(
                            args,
                            &plan,
                            &discovered.used_directory,
                            &out,
                            dry_run,
                        );
                    }
                    Err(legacy_err) => {
                        // 旧流程失败：只有目录里确实存在欧加 super_def 时才回退欧加散包，
                        // 否则保留旧口径错误信息。
                        if kun_storage::oplus_super::discover_definition_files(Path::new(&dir))
                            .is_empty()
                        {
                            return error_exit("plan", legacy_err.message);
                        }
                    }
                }
            }
            run_oplus_super_merge(args, &dir, &out, dry_run, None)
        }
        // ── Meta Super：官方 ROM 解包目录（MY_MANIFEST + META/super_def.<NV>.json）──
        // 与上面的 `super-merge` 共用同一套纯 Rust LP 元数据生成与写盘实现；
        // 这里额外负责从 MY_MANIFEST 的 NV 精确选中 super_def，避免用户猜文件名。
        Some("rom-scan") | Some("meta-super-scan") => storage_rom_scan(args),
        Some("rom-build") | Some("meta-super-build") => storage_rom_build(args),
        Some("simg2img") | Some("unsparse") => {
            let Some(src) = opt_string(args, "file") else {
                return error_exit("usage", "--file <sparse.img> 必填");
            };
            let Some(dst) = opt_string(args, "out") else {
                return error_exit("usage", "--out <raw.img> 必填");
            };
            match kun_storage::sparse::expand_to_file(&src, &dst) {
                Ok(bytes) => {
                    emit(
                        "simg2img",
                        json!({ "file": src, "out": dst, "bytes": bytes }),
                    );
                    0
                }
                Err(e) => error_exit("expand", e),
            }
        }
        // ── lpunpack：从 super.img 拆动态分区 ──────────────────────────────
        Some("lpunpack") => {
            let Some(path) = opt_string(args, "file") else {
                return error_exit("usage", "--file <super.img> 必填");
            };
            // 只列不拆
            if has_flag(args, "list") || opt_string(args, "out").is_none() {
                return match kun_storage::lpunpack::read_layout(&path) {
                    Ok(layout) => {
                        let list: Vec<_> = layout
                            .partitions
                            .iter()
                            .map(|p| {
                                json!({
                                    "name": p.name,
                                    "bytes": layout.partition_size(p).unwrap_or(0),
                                    "extents": p.num_extents,
                                })
                            })
                            .collect();
                        emit(
                            "lpunpack",
                            json!({
                                "file": path,
                                "sectorSize": layout.geometry.logical_block_size,
                                "slots": layout.geometry.metadata_slot_count,
                                "sparse": layout.source_sparse,
                                "groups": layout.groups,
                                "partitions": list,
                            }),
                        );
                        0
                    }
                    Err(e) => error_exit("parse", e),
                };
            }
            let out_dir = opt_string(args, "out").unwrap_or_default();
            let only = opt_string(args, "partition");
            match only {
                Some(name) => match kun_storage::lpunpack::extract_partition(&path, &name, &out_dir) {
                    Ok(done) => {
                        emit(
                            "lpunpack",
                            json!({ "file": path, "out": done.path, "bytes": done.bytes }),
                        );
                        0
                    }
                    Err(e) => error_exit("extract", e),
                },
                None => match kun_storage::lpunpack::unpack_all(&path, &out_dir) {
                    Ok((done, failed)) => {
                        let files: Vec<_> = done
                            .iter()
                            .map(|d| json!({ "name": d.name, "path": d.path, "bytes": d.bytes }))
                            .collect();
                        emit(
                            "lpunpack",
                            json!({ "file": path, "out": out_dir, "files": files, "failed": failed }),
                        );
                        if failed.is_empty() { 0 } else { 2 }
                    }
                    Err(e) => error_exit("extract", e),
                },
            }
        }
        // ── OFP 解密 ────────────────────────────────────────────────────────
        Some("ofp") => {
            let Some(path) = opt_string(args, "file") else {
                return error_exit("usage", "--file <x.ofp> 必填");
            };
            if has_flag(args, "list") || opt_string(args, "out").is_none() {
                return match kun_storage::ofp::inspect(&path) {
                    Ok(info) => {
                        let list: Vec<_> = info
                            .entries
                            .iter()
                            .map(|e| {
                                json!({
                                    "name": e.name,
                                    "file": e.filename,
                                    "bytes": e.length,
                                    "encrypted": e.encrypted_length,
                                })
                            })
                            .collect();
                        emit(
                            "ofp",
                            json!({
                                "file": path,
                                "project": info.header.project,
                                "cpu": info.header.cpu,
                                "flash": info.header.flash_type,
                                "info": info.header.project_info,
                                "keyIndex": info.header.key_index,
                                "entries": list,
                            }),
                        );
                        0
                    }
                    Err(e) => error_exit("parse", e),
                };
            }
            let out_dir = opt_string(args, "out").unwrap_or_default();
            let only = opt_string(args, "entry");
            match only {
                Some(name) => match kun_storage::ofp::decrypt_one(&path, &name, &out_dir) {
                    Ok(done) => {
                        emit(
                            "ofp",
                            json!({ "file": path, "out": done.path, "bytes": done.bytes }),
                        );
                        0
                    }
                    Err(e) => error_exit("decrypt", e),
                },
                None => match kun_storage::ofp::decrypt_all(&path, &out_dir) {
                    Ok((header, done, failed)) => {
                        let files: Vec<_> = done
                            .iter()
                            .map(|d| json!({ "name": d.name, "path": d.path, "bytes": d.bytes }))
                            .collect();
                        emit(
                            "ofp",
                            json!({
                                "file": path,
                                "project": header.project,
                                "cpu": header.cpu,
                                "out": out_dir,
                                "files": files,
                                "failed": failed,
                            }),
                        );
                        if failed.is_empty() { 0 } else { 2 }
                    }
                    Err(e) => error_exit("decrypt", e),
                },
            }
        }
        // ── 从 scatter 重建 GPT ────────────────────────────────────────────
        Some("gpt-rebuild") | Some("rebuild-gpt") => {
            let Some(scatter_path) = opt_string(args, "scatter") else {
                return error_exit("usage", "--scatter <scatter.txt> 必填");
            };
            let sector_size: u32 = match opt_parsed::<u32>(args, "sector-size") {
                Ok(Some(v)) if v >= 512 => v,
                Ok(None) => 4096,
                Ok(Some(v)) => {
                    return error_exit("invalid_input", format!("--sector-size 非法：{v}"))
                }
                Err(e) => return error_exit("invalid_input", e),
            };
            let total_sectors: Option<u64> = match opt_parsed::<u64>(args, "total-sectors") {
                Ok(v) => v,
                Err(e) => return error_exit("invalid_input", e),
            };

            let info = kun_mtk::scatter::parse_file(std::path::Path::new(&scatter_path));
            if !info.valid {
                return error_exit(
                    "parse",
                    format!("scatter 解析失败：{}", info.error_message),
                );
            }
            // 只取主存储区的分区（boot 区/别的 LUN 不能进 LUN0 的 GPT）。
            // 并且要跳过 pgpt / sgpt —— 它们**就是** GPT 本体，属于元数据而非分区，
            // 让它们进表会与 GPT 头/表所在扇区重叠（scatter 里 pgpt 常从 LBA 0 开始）。
            let mut skipped_meta = Vec::new();
            let entries: Vec<(String, u64, u64)> = info
                .partitions
                .iter()
                .filter(|p| {
                    p.region.eq_ignore_ascii_case("EMMC_USER")
                        || p.region.to_ascii_uppercase().starts_with("UFS_LU0")
                })
                .filter(|p| {
                    let lower = p.name.to_lowercase();
                    let is_gpt_meta = lower == "pgpt"
                        || lower == "sgpt"
                        || lower == "gpt"
                        || lower.starts_with("pgpt")
                        || lower.starts_with("sgpt");
                    if is_gpt_meta {
                        skipped_meta.push(p.name.clone());
                    }
                    !is_gpt_meta
                })
                .map(|p| (p.name.clone(), p.start_address, p.size))
                .collect();
            for name in &skipped_meta {
                emit_log(&format!("跳过 {name}：它是 GPT 本体，不是普通分区"));
            }
            if entries.is_empty() {
                return error_exit(
                    "parse",
                    "scatter 里没有 EMMC_USER / UFS_LU0 区域的分区",
                );
            }
            // 未给整盘大小就按「最后一个分区的结束」推算，再留 1 MiB 余量。
            let inferred = entries
                .iter()
                .map(|(_, off, len)| off.saturating_add(*len))
                .max()
                .unwrap_or(0);
            let total = match total_sectors {
                Some(n) => n,
                None => (inferred + 1024 * 1024).div_ceil(sector_size as u64),
            };

            let options = kun_storage::gptbuild::GptBuildOptions {
                sector_size,
                total_sectors: total,
                ..Default::default()
            };
            match kun_storage::gptbuild::build_from_layout(&entries, &options) {
                Ok(image) => {
                    let out = opt_string(args, "out");
                    let mut primary_path = String::new();
                    let mut backup_path = String::new();
                    if let Some(dir) = &out {
                        if let Err(e) = std::fs::create_dir_all(dir) {
                            return error_exit("io", format!("创建 {dir} 失败：{e}"));
                        }
                        let p = format!("{dir}/pgpt.bin");
                        let b = format!("{dir}/sgpt.bin");
                        if let Err(e) = std::fs::write(&p, &image.primary) {
                            return error_exit("io", format!("写入 {p} 失败：{e}"));
                        }
                        if let Err(e) = std::fs::write(&b, &image.backup) {
                            return error_exit("io", format!("写入 {b} 失败：{e}"));
                        }
                        primary_path = p;
                        backup_path = b;
                    }
                    let list: Vec<_> = image
                        .partitions
                        .iter()
                        .map(|p| {
                            json!({
                                "name": p.name,
                                "firstLba": p.first_lba,
                                "lastLba": p.last_lba,
                                "sectors": p.sector_count(),
                            })
                        })
                        .collect();
                    emit(
                        "gptRebuild",
                        json!({
                            "scatter": scatter_path,
                            "chip": info.chip_name,
                            "sectorSize": sector_size,
                            "totalSectors": total,
                            "backupStartLba": image.backup_start_lba,
                            "diskGuid": kun_storage::gptbuild::format_guid(&image.disk_guid),
                            "partitions": list,
                            "primary": primary_path,
                            "backup": backup_path,
                        }),
                    );
                    0
                }
                Err(e) => error_exit("build", e),
            }
        }
        _ => {
            eprintln!("用法：kunclient-cli storage <子命令>");
            eprintln!("  gpt --file <gpt.bin> [--lun 0] [--sector-size 4096]");
            eprintln!("  payload --file <payload.bin>");
            eprintln!("  sparse --file <img>             # 只看信息");
            eprintln!("  simg2img --file <sparse> --out <raw>");
            eprintln!("  lpunpack --file <super.img> [--out <目录>] [--partition <名>] [--list]");
            eprintln!("  ofp --file <x.ofp> [--out <目录>] [--entry <名>] [--list]");
            eprintln!("  gpt-rebuild --scatter <scatter.txt> [--out <目录>] [--sector-size 4096] [--total-sectors N]");
            eprintln!("  rawprogram --dir <固件目录>");
            eprintln!("  super-merge --dir <固件目录> [--def <super_def.json>] [--out <super.img>] [--dry-run] --yes");
            64
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 构造一份 4096 扇区、GPT 头在扇区 1 的最小设备 dump（与 kun-mtk::storage 单测同口径）。
    fn fake_device_gpt() -> Vec<u8> {
        const SECTOR: usize = 4096;
        let mut data = vec![0u8; SECTOR * 6];
        // LBA1：GPT 头
        let h = &mut data[SECTOR..SECTOR + 92];
        h[0..8].copy_from_slice(b"EFI PART");
        h[12..16].copy_from_slice(&(SECTOR as u32).to_le_bytes());
        h[20..24].copy_from_slice(&2u32.to_le_bytes());
        h[40..48].copy_from_slice(&34u64.to_le_bytes());
        h[48..56].copy_from_slice(&(1000u64).to_le_bytes());
        h[72..80].copy_from_slice(&2u64.to_le_bytes());
        h[80..84].copy_from_slice(&4u32.to_le_bytes());
        h[84..88].copy_from_slice(&128u32.to_le_bytes());
        // LBA2：两个分区项（boot / userdata）
        let mut entry = |idx: usize, name: &str, first: u64, last: u64| -> Vec<u8> {
            let mut e = vec![0u8; 128];
            e[0..16].copy_from_slice(&[0x11; 16]);
            e[32..40].copy_from_slice(&first.to_le_bytes());
            e[40..48].copy_from_slice(&last.to_le_bytes());
            for (i, u) in name.encode_utf16().enumerate() {
                e[56 + i * 2..58 + i * 2].copy_from_slice(&u.to_le_bytes());
            }
            let start = SECTOR * 2 + idx * 128;
            data[start..start + 128].copy_from_slice(&e);
            e
        };
        entry(0, "boot", 34, 49);
        entry(1, "userdata", 50, 99);
        data
    }

    #[test]
    fn read_gpt_items_carry_addr_size_region() {
        let data = fake_device_gpt();
        let (sector, items) = mtk_gpt_event_items(&data, "UFS_LU0").unwrap();
        assert_eq!(sector, 4096);
        assert_eq!(items.len(), 2);
        let boot = &items[0];
        assert_eq!(boot["name"], "boot");
        assert_eq!(boot["firstLba"], 34);
        assert_eq!(boot["lastLba"], 49);
        assert_eq!(boot["addr"], 34u64 * 4096);
        assert_eq!(boot["size"], 16u64 * 4096);
        assert_eq!(boot["region"], "UFS_LU0");
        let userdata = &items[1];
        assert_eq!(userdata["name"], "userdata");
        assert_eq!(userdata["addr"], 50u64 * 4096);
    }

    #[test]
    fn read_gpt_items_reject_non_gpt() {
        assert!(mtk_gpt_event_items(&[0u8; 8192], "EMMC_USER").is_err());
    }

    #[test]
    fn region_name_matches_scatter_convention() {
        use kun_mtk::types::StorageType;
        assert_eq!(mtk_region_name(StorageType::Ufs, 0), "UFS_LU0");
        assert_eq!(mtk_region_name(StorageType::Emmc, 0), "EMMC_USER");
        assert_eq!(mtk_region_name(StorageType::Emmc, 1), "EMMC_BOOT_1");
        // 生成的 region 必须能被 DA 目标映射识别
        assert!(kun_mtk::types::region_to_target(&mtk_region_name(StorageType::Ufs, 0), StorageType::None).is_some());
        assert!(kun_mtk::types::region_to_target(&mtk_region_name(StorageType::Emmc, 0), StorageType::None).is_some());
    }
}
