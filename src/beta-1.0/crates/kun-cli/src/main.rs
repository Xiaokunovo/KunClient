// `kunclient-cli` — 无头 NDJSON CLI（对齐 C++ headless 模式的对外契约）。
//
// 契约（docs/rust-rewrite-plan.md「外部兼容契约」）：
//   · stdout 每行一个 JSON 对象：{"type": "...", "ts": <unix 秒>, "data": {...}}
//   · `stateKey` 小驼峰标识集合不变（stateText 的中文可以改措辞，key 不行）
//
// 命令：
//   kunclient-cli --version | state-keys
//   kunclient-cli edl ping --port COM4 [--timeout-ms N]
//   kunclient-cli edl info --port COM4 --programmer <file.melf> [--skip-identity] [--storage ufs|emmc]
//   kunclient-cli edl read-gpt --port COM4 --programmer <file.melf> [--lun 0] [--sector-size 4096] [--output gpt.bin]
//   kunclient-cli edl flash --port COM4 --programmer <file.melf> --package <dir>
//                           [--storage ufs|emmc] [--sector-size 4096] [--lun 0]
//                           [--erase] [--dry-run] [--yes]
//   kunclient-cli edl reboot --port COM4 --programmer <file.melf> [--edl]
//   --programmer 也接受 9008devprg 的 qsahara_device_programmer.xml（按同级 8 镜像走 Sahara 多镜像引导）
//   kunclient-cli edl reset --port COM4
//
// 维护类（UI「高通功能」菜单）：
//   storage-info | chip-info | read-version | read --out <dir> --partition <名>
//   sample [--partition <名>] | erase-part --partition <名> --yes
//   format-disk --lun N --yes | erase-lun --lun N --yes | write-gpt --file <bin> --yes
//   baseband-backup --out <dir> | oem-unlock --yes | check-bcb | clear-bcb --yes
//   factory-reset --yes
//
// 所有命令失败时输出 {"type":"error", "data":{"kind","message"}} 并以退出码 2 结束；
// 成功时以退出码 0 结束。刷写/擦除类命令必须显式 --yes，否则拒绝执行（退出码 64）。

use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kun_app::edl_session::{
    ConfigureOutcome, LinkState, VipAuth, adopt_firehose, configure_storage_with_vip,
    finish_pending_sahara_transfer, probe_link_state, upload_programmer, upload_sahara_images,
};
use kun_app::sahara_programmer::{self as sahara_xml, is_programmer_xml};
use kun_core::{scan_start_elements, SessionState};
use kun_edl::firehose::FirehoseClient;
use kun_edl::{Callbacks, SerialPortTransport};
use kun_storage::lun_capacity::resolve_sector_expression;
use kun_storage::patch::sectors_for_bytes;
use kun_storage::rawprogram;

mod mtk_storage;

// lib 目标里没有 main（同一文件既做 lib 又做 bin），显式允许这条告警；
// bin 目标下 `main` 是入口，这条属性对它无影响。
#[cfg_attr(not(test), allow(dead_code))]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = run(&args);
    std::process::exit(code);
}

/// 供 `kun-ui` 内嵌调用（单文件 busybox 模式）。
///
/// 返回进程退出码：0 成功 / 2 失败 / 64 用法或缺少确认。
/// 注意：会**直接写 stdout**（NDJSON），调用方负责把它转成自己的日志。
pub fn run_args(args: &[String]) -> i32 {
    run(args)
}

fn run(args: &[String]) -> i32 {
    // 订阅闸门预热：只读本地 subscription.dat 快照，不发网络。
    // 与 C++ HeadlessMain 的 AuthSession::restore + primeGateFromCache 同口径。
    prime_license_gate();
    match args.first().map(String::as_str) {
        Some("--version") | Some("version") => {
            emit(
                "version",
                serde_json::json!({
                    "name": "kunclient-cli",
                    "version": env!("CARGO_PKG_VERSION"),
                    "note": "Rust 重写版：协议栈/解析层可真机（serial feature）",
                }),
            );
            0
        }
        Some("state-keys") => {
            let keys: Vec<&str> = [
                SessionState::Disconnected,
                SessionState::OpeningPort,
                SessionState::SaharaHandshake,
                SessionState::UploadingProgrammer,
                SessionState::OplusVipVerification,
                SessionState::WaitingForFirehose,
                SessionState::Configuring,
                SessionState::Ready,
                SessionState::Reading,
                SessionState::Writing,
                SessionState::Erasing,
                SessionState::Rebooting,
                SessionState::Failed,
            ]
            .iter()
            .map(|s| s.key())
            .collect();
            emit("stateKeys", serde_json::json!({ "keys": keys }));
            0
        }
        Some("edl") => run_edl(&args[1..]),
        Some("mtk") => mtk_storage::run_mtk(&args[1..]),
        Some("storage") => mtk_storage::run_storage(&args[1..]),
        Some("tools") => run_tools(&args[1..]),
        Some("history") => run_history(&args[1..]),
        _ => {
            eprintln!("KunClient headless CLI（Rust 重写）");
            eprintln!("用法：");
            eprintln!("  kunclient-cli --version");
            eprintln!("  kunclient-cli state-keys");
            eprintln!("  kunclient-cli edl vip --port <COMx> --programmer <file> --digest <Digest.bin> --sign <Sign.bin>");
            eprintln!("  kunclient-cli edl ports                 # 枚举真实串口");
            eprintln!("  kunclient-cli edl ping --port <COMx> [--programmer <file.melf>] [--skip-identity]");
            eprintln!("  kunclient-cli edl info --port <COMx> [--programmer <file.melf>] [--resume] [--skip-identity]");
            eprintln!("  kunclient-cli edl read-gpt --port <COMx> [--programmer <file.melf>] [--resume] [--lun N] [--output gpt.bin]");
            eprintln!("  kunclient-cli edl flash --port <COMx> [--programmer <file.melf>] --package <dir> [--yes|--dry-run]");
            eprintln!("  kunclient-cli edl flash --port <COMx> --image <分区>=<镜像> [--image …] --yes  # 单刷指定分区镜像");
            eprintln!("  kunclient-cli edl reboot --port <COMx> [--programmer <file.melf>] [--edl]");
            eprintln!("  kunclient-cli edl reset --port <COMx>       # Firehose 卡住时复位设备");
            eprintln!("  ── 维护类（对应 UI「高通功能」菜单，写类必须 --yes）──");
            eprintln!("  kunclient-cli edl storage-info --port <COMx> --programmer <file>   # 逐 LUN 容量/型号");
            eprintln!("  kunclient-cli edl chip-info    --port <COMx> --programmer <file>   # 字库厂商/类型/序列号");
            eprintln!("  kunclient-cli edl read-version --port <COMx> --programmer <file>   # 品牌/机型/Android/补丁");
            eprintln!("  kunclient-cli edl read --out <目录> --partition <名> [--partition …]");
            eprintln!("  kunclient-cli edl sample [--partition <名> …]                      # 抽样回读校验");
            eprintln!("  kunclient-cli edl erase-part --partition <名> [--no-protect] --yes");
            eprintln!("  kunclient-cli edl format-disk --lun N --yes   # 清数据区，保留 GPT");
            eprintln!("  kunclient-cli edl erase-lun  --lun N --yes    # 整盘清零，含 GPT");
            eprintln!("  kunclient-cli edl write-gpt  --file gpt_mainN.bin --yes");
            eprintln!("  kunclient-cli edl baseband-backup --out <目录>");
            eprintln!("  kunclient-cli edl oem-unlock --yes           # devinfo 解锁字节置 1");
            eprintln!("  kunclient-cli edl check-bcb | clear-bcb --yes");
            eprintln!("  kunclient-cli edl reboot-to --target system|recovery|fastbootd --yes");
            eprintln!("  kunclient-cli edl fdl-mi --phase token | --phase enter --sig <hex|base64> --yes");
            eprintln!("  kunclient-cli edl factory-reset --yes        # 擦 userdata + metadata");
            eprintln!("  kunclient-cli edl flash … [--keep-data] [--reboot] [--yes]");
            eprintln!("  kunclient-cli storage gpt|payload|sparse|rawprogram --file/--dir <路径>");
            eprintln!("  kunclient-cli mtk scan|da|info|flash [--yes]");
            eprintln!("  kunclient-cli mtk gpt-parse|bootctrl|seccfg|rpmb --file <镜像>   # 只读解析");
            eprintln!("  kunclient-cli history list|export|clear|append   # 刷机历史（flash-history.jsonl）");
            eprintln!("  kunclient-cli tools check | adb-devices | adb-info | adb-reboot-edl | fastboot-devices | scrcpy");
            64 // EX_USAGE
        }
    }
}

// ------------------------------------------------------------------- 刷机历史

/// `kunclient-cli history list|export|clear|append`
///
/// 读写 `flash-history.jsonl`（与 UI 同一份文件，`kun_app::diag::FlashHistory`）。
fn run_history(args: &[String]) -> i32 {
    use kun_app::diag::{records_to_csv, FlashHistory, FlashRecord};
    let history = FlashHistory::new();
    match args.first().map(String::as_str) {
        Some("list") | None => {
            let records = history.records();
            let success = records.iter().filter(|r| r.success).count();
            emit(
                "history",
                serde_json::json!({
                    "file": history.file_path().to_string_lossy(),
                    "total": records.len(),
                    "success": success,
                    "failed": records.len() - success,
                    "records": records.iter().take(200).map(|r| serde_json::json!({
                        "time": r.time_ms,
                        "operation": r.operation,
                        "device": r.device,
                        "package": r.package,
                        "partitions": r.partitions,
                        "success": r.success,
                        "message": r.message,
                        "durationMs": r.duration_ms,
                    })).collect::<Vec<_>>(),
                }),
            );
            0
        }
        Some("export") => {
            let records = history.records();
            if records.is_empty() {
                return error_exit("history", "没有记录可导出");
            }
            let out = opt_string(args, "out").unwrap_or_else(|| {
                history.file_path().with_extension("csv").to_string_lossy().into_owned()
            });
            let csv = records_to_csv(&records);
            match std::fs::write(&out, format!("\u{feff}{csv}")) {
                Ok(_) => {
                    emit("historyExported", serde_json::json!({ "file": out, "count": records.len() }));
                    0
                }
                Err(e) => error_exit("history", format!("写入 {out} 失败：{e}")),
            }
        }
        Some("clear") => {
            // 清空历史是不可逆的破坏性动作：必须显式 --yes。
            if !has_flag(args, "yes") {
                emit("error", serde_json::json!({
                    "kind": "confirm",
                    "message": "清空刷机历史不可恢复：确认无误后加 --yes 再执行",
                }));
                return 64;
            }
            let path = history.file_path();
            let count = history.records().len();
            history.clear();
            emit("historyCleared", serde_json::json!({
                "file": path.to_string_lossy(),
                "removed": count,
            }));
            0
        }
        Some("append") => {
            // 供外部脚本/自动化补录一条记录（不带 --success 即失败记录）。
            let Some(operation) = opt_string(args, "operation") else {
                return error_exit("usage", "--operation <名称> 必填");
            };
            let record = FlashRecord {
                time_ms: kun_app::billing_service::unix_now_ms(),
                operation,
                device: opt_string(args, "device").unwrap_or_default(),
                package: opt_string(args, "package").unwrap_or_default(),
                partitions: opt_string(args, "partitions").unwrap_or_default(),
                success: has_flag(args, "success"),
                message: opt_string(args, "message").unwrap_or_default(),
                duration_ms: opt::<i64>(args, "duration-ms").unwrap_or(0),
            };
            if history.append(record) {
                emit("historyAppended", serde_json::json!({ "file": history.file_path().to_string_lossy() }));
                0
            } else {
                error_exit("history", "写 flash-history.jsonl 失败")
            }
        }
        Some(other) => {
            eprintln!("history 子命令：list | export [--out <csv>] | clear | append --operation <名> [--success]");
            eprintln!("未知子命令：{other}");
            64
        }
    }
}

// ------------------------------------------------------------------- 外部工具（真实调用）

fn run_tools(args: &[String]) -> i32 {
    use kun_app::external_tools as t;
    let paths = t::ToolsPaths::detect();
    match args.first().map(String::as_str) {
        Some("check") => {
            let adb = paths.adb_exists();
            let fastboot = paths.fastboot_exists();
            let scrcpy = paths.scrcpy.as_ref().is_some_and(|path| path.is_file());
            emit("toolsCheck", serde_json::json!({
                "adb": adb, "fastboot": fastboot, "scrcpy": scrcpy,
            }));
            if adb && fastboot && scrcpy { 0 } else { 2 }
        }
        Some("adb-devices") => match t::adb_devices(&paths) {
            Ok(devices) => {
                let list: Vec<_> = devices
                    .iter()
                    .map(|d| serde_json::json!({
                        "serial": d.serial, "product": d.product, "model": d.model, "device": d.device
                    }))
                    .collect();
                emit("adbDevices", serde_json::json!({ "devices": list }));
                0
            }
            Err(e) => error_exit("adb", e),
        },
        Some("adb-info") => {
            let serial = match opt_string(args, "serial").or_else(|| args.get(1).cloned()) {
                Some(s) => s,
                None => return error_exit("adb", "缺少 --serial <序列号>"),
            };
            match t::adb_devices(&paths) {
                Ok(devices) if devices.iter().any(|device| device.serial == serial) => {}
                Ok(_) => return error_exit("adb", format!("设备 {serial} 未在线或未授权，请确认 USB 调试并重新扫描。")),
                Err(err) => return error_exit("adb", err),
            }
            let mut info = serde_json::Map::new();
            info.insert("serial".into(), serde_json::Value::String(serial.clone()));
            info.insert("rooted".into(), serde_json::Value::Bool(t::adb_is_root(&paths, &serial)));
            for key in ["ro.product.model", "ro.product.device", "ro.build.version.release", "ro.serialno"] {
                if let Ok(v) = t::adb_getprop(&paths, &serial, key) {
                    info.insert(key.into(), serde_json::Value::String(v));
                }
            }
            emit("adbInfo", serde_json::Value::Object(info));
            0
        }
        Some("adb-reboot-edl") => {
            let serial = match opt_string(args, "serial").or_else(|| args.get(1).cloned()) {
                Some(s) => s,
                None => return error_exit("adb", "缺少 --serial <序列号>"),
            };
            match t::adb_reboot(&paths, &serial, t::AdbRebootMode::Edl) {
                Ok(out) => {
                    emit("adbReboot", serde_json::json!({ "serial": serial, "mode": "edl", "ok": out.ok }));
                    0
                }
                Err(e) => error_exit("adb", e),
            }
        }
        Some("fastboot-devices") => match t::fastboot_devices(&paths) {
            Ok(devices) => {
                emit("fastbootDevices", serde_json::json!({ "devices": devices }));
                0
            }
            Err(e) => error_exit("fastboot", e),
        },
        Some("scrcpy") => {
            let serial = opt_string(args, "serial");
            match t::scrcpy_start(&paths, serial.as_deref(), &[]) {
                Ok(child) => {
                    emit("scrcpy", serde_json::json!({ "started": true, "pid": child.id() }));
                    0
                }
                Err(e) => error_exit("scrcpy", e),
            }
        }
        // ── 小米 OTA 查询（miotaV3，Shawu XiaomiOtaService 移植）──
        Some("xiaomi-ota") => {
            let (Some(codename), Some(version), Some(android)) = (
                opt_string(args, "codename"),
                opt_string(args, "version"),
                opt_string(args, "android"),
            ) else {
                return error_exit(
                    "usage",
                    "用法：tools xiaomi-ota --codename <代号> --version <版本号> --android <Android 版本>",
                );
            };
            match kun_app::xiaomi_ota::query_ota(&codename, &version, &android) {
                Ok(Some(url)) => {
                    emit("xiaomiOta", serde_json::json!({ "url": url }));
                    0
                }
                Ok(None) => {
                    emit("xiaomiOta", serde_json::json!({ "url": null, "note": "未找到可用 ROM" }));
                    0
                }
                Err(e) => error_exit("xiaomi-ota", e),
            }
        }
        // ── 欧加系 ROM 直链目录（小洺 ROM 下载器数据，内置 318 机型 / 4050 条）──
        Some("oplus-rom") => {
            let catalog = kun_app::oplus_rom::builtin_catalog();
            let query = opt_string(args, "search").unwrap_or_default();
            let version_filter = opt_string(args, "version").unwrap_or_default();
            let hits = catalog.search(&query);
            let devices: Vec<_> = hits
                .iter()
                .map(|d| {
                    let versions: Vec<_> = catalog
                        .versions(d, &version_filter)
                        .iter()
                        .map(|v| serde_json::json!({ "name": v.name, "url": v.url }))
                        .collect();
                    serde_json::json!({ "device": d.device, "versions": versions })
                })
                .collect();
            emit(
                "oplusRom",
                serde_json::json!({
                    "deviceCount": catalog.device_count(),
                    "linkCount": catalog.link_count(),
                    "matched": devices.len(),
                    "devices": devices,
                }),
            );
            0
        }
        // ── AVB vbmeta / footer 解析 ──
        Some("avb-info") => {
            let Some(path) = opt_string(args, "file") else {
                return error_exit("usage", "--file <带 AVB footer 的镜像 或 裸 vbmeta blob> 必填");
            };
            let data = match std::fs::read(&path) {
                Ok(d) => d,
                Err(e) => return error_exit("io", e),
            };
            match kun_storage::avb::parse_image_info(&data) {
                Some(info) => {
                    emit("avbInfo", serde_json::json!({
                        "file": path,
                        "algorithm": info.algorithm_name,
                        "rollbackIndex": info.rollback_index,
                        "flags": info.flags,
                        "rollbackIndexLocation": info.rollback_index_location,
                        "releaseString": info.release_string,
                        "originalImageSize": info.original_image_size,
                        "imageSize": info.image_size,
                        "hashDescriptors": info.hash_descriptors.iter().map(|d| serde_json::json!({
                            "partitionName": d.partition_name,
                            "hashAlgorithm": d.hash_algorithm,
                            "imageSize": d.image_size,
                            "salt": hex::encode(&d.salt),
                            "digest": hex::encode(&d.digest),
                            "flags": d.flags,
                        })).collect::<Vec<_>>(),
                        "propertyDescriptors": info.property_descriptors.iter().map(|p| serde_json::json!({
                            "key": p.key, "value": p.value,
                        })).collect::<Vec<_>>(),
                    }));
                    0
                }
                None => error_exit("avb", "未检测到 AVB footer / vbmeta（AVB0）"),
            }
        }
        // ── 给镜像追加 AVB hash footer（用户自己的 RSA 私钥 PEM）──
        Some("avb-hash-footer") => {
            let (Some(image), Some(key), Some(partition)) = (
                opt_string(args, "image"),
                opt_string(args, "key"),
                opt_string(args, "partition"),
            ) else {
                return error_exit(
                    "usage",
                    "用法：tools avb-hash-footer --image <img> --key <private.pem> --partition <名> --out <out.img> [--alg SHA256_RSA2048] [--salt-hex <hex>] [--rollback N] [--flags N] [--location N]",
                );
            };
            if partition.trim().is_empty() {
                return error_exit("usage", "缺少 --partition <分区名>（如 boot / vendor_boot）");
            }
            let out = opt_string(args, "out").unwrap_or_else(|| format!("{image}.avb"));
            let image_bytes = match std::fs::read(&image) {
                Ok(d) => d,
                Err(e) => return error_exit("io", format!("读取 {image} 失败：{e}")),
            };
            let key_pem = match std::fs::read_to_string(&key) {
                Ok(k) => k,
                Err(e) => return error_exit("io", format!("读取私钥 {key} 失败：{e}")),
            };
            let alg = match opt_string(args, "alg") {
                Some(name) => match kun_storage::avb::AvbAlgorithm::from_name(&name) {
                    Some(a) => a,
                    None => return error_exit("usage", format!("未知算法：{name}")),
                },
                None => match kun_storage::avb::detect_key_algorithm(&key_pem) {
                    Ok(a) => a,
                    Err(e) => return error_exit("avb", e),
                },
            };
            let salt = match opt_string(args, "salt-hex") {
                Some(s) => match hex::decode(s.trim()) {
                    Ok(b) => b,
                    Err(e) => return error_exit("usage", format!("--salt-hex 非法：{e}")),
                },
                None => Vec::new(),
            };
            let rollback = opt::<u64>(args, "rollback").unwrap_or(0);
            let flags = opt::<u32>(args, "flags").unwrap_or(0);
            let location = opt::<u32>(args, "location").unwrap_or(0);
            match kun_storage::avb::add_hash_footer(
                &image_bytes,
                &partition,
                alg.hash_name(),
                &salt,
                alg,
                &key_pem,
                rollback,
                flags,
                location,
                &[],
                flags & 1 != 0,
            ) {
                Ok(signed) => match std::fs::write(&out, &signed) {
                    Ok(()) => {
                        emit(
                            "avbHashFooter",
                            serde_json::json!({
                                "image": image,
                                "out": out,
                                "partition": partition,
                                "algorithm": alg.name(),
                                "bytes": signed.len(),
                                "rollbackIndex": rollback,
                            }),
                        );
                        0
                    }
                    Err(e) => error_exit("io", format!("写入 {out} 失败：{e}")),
                },
                Err(e) => error_exit("avb", e),
            }
        }
        // ── EXT4 / EROFS 镜像只读浏览 ──
        Some("image-ls") => {
            let Some(file) = opt_string(args, "file") else {
                return error_exit("usage", "--file <ext4/erofs 镜像> [--path /目录] 必填");
            };
            let dir = opt_string(args, "path").unwrap_or_else(|| "/".to_string());
            let mut fs = match kun_storage::imagefs::ImageFs::open(std::path::Path::new(&file)) {
                Ok(fs) => fs,
                Err(e) => return error_exit("imagefs", e),
            };
            match fs.list_dir(&dir) {
                Ok(entries) => {
                    let list: Vec<_> = entries
                        .iter()
                        .map(|e| {
                            serde_json::json!({
                                "name": e.name, "isDir": e.is_dir, "size": e.size,
                            })
                        })
                        .collect();
                    emit(
                        "imageLs",
                        serde_json::json!({
                            "file": file,
                            "kind": fs.kind().as_str(),
                            "path": dir,
                            "entries": list,
                        }),
                    );
                    0
                }
                Err(e) => error_exit("imagefs", e),
            }
        }
        Some("image-cat") => {
            let (Some(file), Some(path)) = (opt_string(args, "file"), opt_string(args, "path")) else {
                return error_exit("usage", "--file <ext4/erofs 镜像> --path <文件路径> [--out <文件>] 必填");
            };
            let mut fs = match kun_storage::imagefs::ImageFs::open(std::path::Path::new(&file)) {
                Ok(fs) => fs,
                Err(e) => return error_exit("imagefs", e),
            };
            match fs.read_file(&path) {
                Ok(data) => {
                    if let Some(out) = opt_string(args, "out") {
                        if let Err(e) = std::fs::write(&out, &data) {
                            return error_exit("io", format!("写入 {out} 失败：{e}"));
                        }
                        emit(
                            "imageCat",
                            serde_json::json!({
                                "file": file, "path": path, "out": out, "bytes": data.len(),
                                "kind": fs.kind().as_str(),
                            }),
                        );
                    } else {
                        use base64::Engine as _;
                        emit(
                            "imageCat",
                            serde_json::json!({
                                "file": file, "path": path, "bytes": data.len(),
                                "kind": fs.kind().as_str(),
                                "base64": base64::engine::general_purpose::STANDARD.encode(&data),
                            }),
                        );
                    }
                    0
                }
                Err(e) => error_exit("imagefs", e),
            }
        }
        // ── 随包载荷 SHA-256 清单：生成 / 校验 ──
        Some("payload-manifest") => {
            let Some(dir) = opt_string(args, "dir") else {
                return error_exit("usage", "--dir <根目录> --files a,b,c [--out manifest.json] | --verify <manifest.json>");
            };
            let root = std::path::Path::new(&dir);
            if let Some(manifest_path) = opt_string(args, "verify") {
                let text = match std::fs::read_to_string(&manifest_path) {
                    Ok(t) => t,
                    Err(e) => return error_exit("io", format!("读取清单 {manifest_path} 失败：{e}")),
                };
                let manifest = match kun_app::payload_manifest::PayloadManifest::from_json(&text) {
                    Ok(m) => m,
                    Err(e) => return error_exit("payload", e),
                };
                let problems = kun_app::payload_manifest::verify_manifest(root, &manifest);
                emit(
                    "payloadVerify",
                    serde_json::json!({ "dir": dir, "ok": problems.is_empty(), "problems": problems }),
                );
                return if problems.is_empty() { 0 } else { 1 };
            }
            let Some(files) = opt_string(args, "files") else {
                return error_exit("usage", "生成清单需要 --files a,b,c（相对 --dir 的路径列表）");
            };
            let list: Vec<&str> = files.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
            match kun_app::payload_manifest::build_manifest(root, &list) {
                Ok(manifest) => {
                    let json = manifest.to_json();
                    if let Some(out) = opt_string(args, "out") {
                        if let Err(e) = std::fs::write(&out, &json) {
                            return error_exit("io", format!("写入 {out} 失败：{e}"));
                        }
                    }
                    emit(
                        "payloadManifest",
                        serde_json::json!({ "dir": dir, "entries": manifest.entries.len(), "manifest": manifest }),
                    );
                    0
                }
                Err(e) => error_exit("payload", e),
            }
        }
        // ── 欧加机型代号表（OcdtService.DEVICE_CODE_TO_MODEL 60 条）──
        Some("device-code") => {
            let code = opt_string(args, "code").unwrap_or_default();
            let model = opt_string(args, "model").unwrap_or_default();
            if !code.trim().is_empty() {
                match kun_storage::device_codes::oplus_model_name(code.trim()) {
                    Some(name) => {
                        emit("deviceCode", serde_json::json!({
                            "query": code, "code": code.trim().to_uppercase(), "modelName": name,
                        }));
                        0
                    }
                    None => error_exit("device-code", format!("未知机型代号：{code}")),
                }
            } else if !model.trim().is_empty() {
                match kun_storage::device_codes::oplus_device_code(model.trim()) {
                    Some(found) => {
                        emit("deviceCode", serde_json::json!({
                            "query": model, "code": found, "modelName": model.trim(),
                        }));
                        0
                    }
                    None => error_exit("device-code", format!("未找到匹配机型：{model}")),
                }
            } else {
                error_exit("usage", "用法：tools device-code --code <机型代号> | --model <机型名>")
            }
        }
        _ => {
            eprintln!("tools 子命令：adb-devices | adb-info --serial <s> | adb-reboot-edl --serial <s> | fastboot-devices | scrcpy [--serial <s>]");
            eprintln!("  tools xiaomi-ota --codename <c> --version <v> --android <a>   # 小米 OTA 查询（miotaV3）");
            eprintln!("  tools oplus-rom [--search <机型>] [--version <版本筛选>]       # 欧加系 ROM 直链目录");
            eprintln!("  tools avb-info --file <镜像> | tools avb-hash-footer --image <img> --key <pem> --partition <名> --out <out>");
            eprintln!("  tools image-ls --file <img> [--path /目录] | tools image-cat --file <img> --path <文件> [--out <文件>]");
            eprintln!("  tools payload-manifest --dir <根> --files a,b,c [--out m.json] | --dir <根> --verify m.json");
            eprintln!("  tools device-code --code <代号> | --model <机型名>");
            64
        }
    }
}

// ------------------------------------------------------------------- 公共工具

fn opt<T: std::str::FromStr>(args: &[String], name: &str) -> Option<T> {
    let flag = format!("--{name}");
    args.iter()
        .position(|a| a == &flag)
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse::<T>().ok())
}

fn opt_string(args: &[String], name: &str) -> Option<String> {
    let flag = format!("--{name}");
    args.iter()
        .position(|a| a == &flag)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn has_flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == &format!("--{name}"))
}

/// 严格解析可选数值参数：缺失 → `Ok(None)`；给了但缺值/非法 → `Err`。
/// （旧的 `opt()` 在解析失败时静默返回 None，调用方再 `unwrap_or(0)` 会把
/// `--lun abc` 当成 LUN0 —— 对 erase-lun/format-disk 是灾难性默认值。）
fn opt_parsed<T: std::str::FromStr>(args: &[String], name: &str) -> Result<Option<T>, String> {
    let flag = format!("--{name}");
    let Some(index) = args.iter().position(|a| a == &flag) else {
        return Ok(None);
    };
    let Some(raw) = args.get(index + 1) else {
        return Err(format!("--{name} 缺少参数值"));
    };
    raw.parse::<T>()
        .map(Some)
        .map_err(|_| format!("--{name} 的值非法：{raw}"))
}

/// `--lun` 参数：缺省 0，非法值直接报错退出（不静默退回 LUN0）。
fn lun_or_err(args: &[String]) -> Result<u32, i32> {
    opt_parsed::<u32>(args, "lun")
        .map(|value| value.unwrap_or(0))
        .map_err(|e| error_exit("invalid_input", e))
}

/// 把分区名清洗成安全的单层文件名（GPT 分区名来自设备/固件，不可信）。
fn safe_partition_file_name(name: &str, ext: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let cleaned = cleaned.trim_matches('.').trim();
    if cleaned.is_empty() {
        format!("partition.{ext}")
    } else {
        format!("{cleaned}.{ext}")
    }
}

fn emit(event_type: &str, data: serde_json::Value) {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let line = serde_json::json!({ "type": event_type, "ts": ts, "data": data });
    write_stdout(&format!("{line}\n"));
}

/// 往 stdout 写一行。
///
/// 为什么不用 `println!`：本 exe 是 GUI 子系统（`windows_subsystem = "windows"`），
/// 被 `cmd` 直接拉起时进程的 stdout 句柄在启动瞬间就是无效的。Rust 的 `println!`
/// 会缓存启动时的那种句柄状态，即便后来 AttachConsole + SetStdHandle 也不会恢复，
/// 结果是「命令跑了、退出码对、但一个字都没有」。这里每次直接调 WriteFile，
/// 拿到当前进程的真实 stdout 句柄，两种启动方式都能出字。
fn write_stdout(text: &str) {
    #[cfg(windows)]
    {
        let bytes = text.as_bytes();
        unsafe {
            unsafe extern "system" {
                fn GetStdHandle(n_std_handle: u32) -> isize;
                fn WriteFile(
                    file: isize,
                    buffer: *const u8,
                    to_write: u32,
                    written: *mut u32,
                    overlapped: *const core::ffi::c_void,
                ) -> i32;
            }
            const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5;
            let handle = GetStdHandle(STD_OUTPUT_HANDLE);
            if handle != 0 && handle != -1 {
                let mut written = 0u32;
                let ok = WriteFile(
                    handle,
                    bytes.as_ptr(),
                    bytes.len() as u32,
                    &mut written,
                    core::ptr::null(),
                );
                if ok != 0 && written as usize == bytes.len() {
                    return;
                }
            }
        }
        // 句柄真的不可用（例如完全没有控制台）：退回普通打印，至少管道场景能出去。
        print!("{text}");
    }
    #[cfg(not(windows))]
    {
        print!("{text}");
    }
}

fn emit_progress(done: u64, total: u64) {
    emit("progress", serde_json::json!({ "done": done, "total": total }));
}

/// 整个任务的实时进度：
/// - `done` 已完成分区数；
/// - `total` 本次任务总分区数；
/// - `fraction` 当前分区内的 0~1 进度（大进度条 = (done + fraction) / total）。
///
/// 以前只在**每个分区写完后**发一次 totalProgress，第一个分区写入期间大进度条一直是 0
/// 甚至不显示，看起来「不会动」。现在 100ms 一次的写入回调里也带上 fraction。
fn emit_total_progress(done: usize, total: usize, fraction: f64, label: &str) {
    emit("totalProgress", serde_json::json!({
        "done": done,
        "total": total,
        "fraction": fraction.clamp(0.0, 1.0),
        "label": label,
    }));
}

fn emit_log(line: &str) {
    emit("log", serde_json::json!({ "message": line }));
}

fn error_exit(kind: &str, message: impl std::fmt::Display) -> i32 {
    emit(
        "error",
        serde_json::json!({
            "kind": kind,
            "message": message.to_string(),
        }),
    );
    2
}

/// 需要订阅才能执行的退出码（与 C++ `HeadlessController::kLicenseExitCode` 一致）。
const LICENSE_EXIT_CODE: i32 = 3;

/// 启动时预热订阅闸门：只读本地 `subscription.dat` 快照，不发网络。
///
/// 与 C++ `HeadlessMain` 的 `AuthSession::restore()` + `SubscriptionService::primeGateFromCache()`
/// 同口径：CLI 也要先看登录态，否则闸门永远认为「未登录」而一律拒绝。
fn prime_license_gate() {
    let mut session = kun_app::auth::AuthSession::new();
    let stored = session.restore() && session.is_logged_in();
    // 界面拉起的子进程：用户没勾「记住登录凭证」时磁盘上没有 login.dat（token 只在界面内存里），
    // 但界面已登录并由 `KUN_UI_SESSION_LOGGED_IN=1` 传下来 —— 不能误判成「请先登录」。
    // 订阅有效性仍由下面的 subscription.dat 快照判定，不绕过订阅闸门。
    let logged_in = stored || kun_app::billing_service::parent_session_logged_in();
    kun_app::billing_service::prime_gate_from_cache(logged_in);
}

/// 破坏性动作的登录闸门。放行返回 true；否则输出 `LICENSE_REQUIRED` 事件并返回 false。
///
/// 免费版下唯一拦截原因是「未登录」。事件形状对齐 C++ `licenseRequired()`，
/// `code` 保留历史值以兼容外部读方。`KC_SKIP_LICENSE=1` 为历史兼容开关。
fn ensure_licensed(action: &str) -> bool {
    if kun_app::billing_service::license_skipped() {
        return true;
    }
    if kun_app::billing_service::MembershipService::ensure_allowed("命令行", action) {
        return true;
    }
    let reason = kun_app::billing_service::take_blocked_notice()
        .map(|n| n.reason)
        .unwrap_or_else(|| "请先登录后再使用该功能".to_string());
    emit(
        "error",
        serde_json::json!({
            "ok": false,
            "kind": "LICENSE_REQUIRED",
            "code": "LICENSE_REQUIRED",
            "message": "请先登录后再使用该功能",
            "reason": reason,
            "action": action,
        }),
    );
    false
}

/// 破坏性 EDL 子命令（与 UI 侧 `is_licensed_action` 保持同一集合）。
pub fn is_licensed_edl_subcommand(sub: &str) -> bool {
    matches!(
        sub,
        "flash"
            | "erase-part"
            | "format-disk"
            | "erase-lun"
            | "write-gpt"
            | "clear-bcb"
            | "factory-reset"
            | "oem-unlock"
            | "reboot-to"
            | "baseband-backup"
            | "read"
            | "sens-read"
            | "sens-write"
            | "vip"
            | "ro"
            | "wo"
            | "e"
            | "fdl-mi"
    )
}

/// 破坏性 MTK 子命令。
fn is_licensed_mtk_subcommand(sub: &str) -> bool {
    matches!(sub, "flash" | "erase" | "write" | "format")
}

/// 必须显式 `--yes` 才执行的 EDL 子命令（缺 `--yes` 时先报确认，不报订阅）。
///
/// 与各处理器里的 `require_yes(...)` 以及 `edl_flash` / `edl_fdl_mi` 自己的 `--yes`
/// 检查保持同一集合；改动这里时记得同步那几处（否则订阅闸门会盖掉确认提示）。
///
/// 注意 `fdl-mi` 只在 `--phase enter` 时才破坏性，`--phase token` 是只读的，
/// 所以由它自己按 phase 判；这里只负责「缺 --yes 时不拦订阅」。
fn needs_yes_flag(sub: &str) -> bool {
    matches!(
        sub,
        "flash"
            | "erase-part"
            | "format-disk"
            | "erase-lun"
            | "write-gpt"
            | "clear-bcb"
            | "factory-reset"
            | "oem-unlock"
            | "reboot-to"
            | "sens-write"
            | "wo"
            | "e"
            | "fdl-mi"
    )
}

fn log_callbacks() -> Callbacks {
    Callbacks::new()
        .with_log(|line| emit_log(line))
        .with_progress(|done, total| emit_progress(done, total))
}

struct Conn {
    /// 端口名：Firehose 探测失败后要按 C++ 流程重开端口再走 Sahara。
    port: String,
    transport: SerialPortTransport,
    cancelled: AtomicBool,
    /// configure 阶段协商出的 payload 上限；创建 FirehoseClient 时必须灌进去，
    /// 否则客户端仍按默认 8 MiB 读，真机上会撞传输层 4 MiB 缓冲上限。
    payload: u64,
}

/// 串口刚枚举 / 上一个句柄刚释放时的瞬时「占用」重试次数与间隔。
///
/// 🔴 2026-12-12 用户反馈「端口被占用」：QFIL / QPST 等工具读过分区表后**串口仍被它占着**，
///    用户切回 KunClient 想直接读表 —— 原来 5 次 × 300ms = 1.5 秒就放弃，根本等不到
///    对方释放（用户切窗口、点按钮的功夫都不够）。
///    改为 10 次 × 500ms = 5 秒：覆盖「用户从别的工具切过来」的真实节奏。
///    端口不存在的永久错误仍然立刻返回，不浪费等待。
const PORT_OPEN_ATTEMPTS: u32 = 10;
const PORT_OPEN_RETRY_DELAY_MS: u64 = 500;

/// 「端口被占用 / 没权限」才值得重试；端口不存在之类的永久错误立刻返回，
/// 否则一个手误的 COM99 会白白多等好几秒。
fn is_port_busy_error(err: &kun_core::Error) -> bool {
    let lower = err.message.to_ascii_lowercase();
    err.message.contains("使用中")
        || err.message.contains("拒绝访问")
        || err.message.contains("占用")
        || lower.contains("access is denied")
        || lower.contains("permission denied")
        || lower.contains("busy")
        || lower.contains("in use")
        || lower.contains("being used")
}

fn retry_open_port_with(
    port: &str,
    attempts: u32,
    delay_ms: u64,
    mut open: impl FnMut(&str) -> kun_core::Result<()>,
) -> kun_core::Result<()> {
    let attempts = attempts.max(1);
    for attempt in 1..=attempts {
        match open(port) {
            Ok(()) => return Ok(()),
            Err(err) => {
                if attempt >= attempts || !is_port_busy_error(&err) {
                    return Err(err);
                }
                emit_log(&format!(
                    "打开 {port} 失败（第 {attempt}/{attempts} 次）：{err}；{delay_ms} ms 后重试…"
                ));
                std::thread::sleep(Duration::from_millis(delay_ms));
            }
        }
    }
    unreachable!("循环要么返回 Ok，要么返回 Err")
}

fn retry_open_port(
    port: &str,
    open: impl FnMut(&str) -> kun_core::Result<()>,
) -> kun_core::Result<()> {
    retry_open_port_with(port, PORT_OPEN_ATTEMPTS, PORT_OPEN_RETRY_DELAY_MS, open)
}

/// 端口打不开时补一句可操作提示，别让用户对着「资源在使用中」猜。
fn port_open_failure_message(err: kun_core::Error) -> String {
    let busy = is_port_busy_error(&err);
    let mut message = err.to_string();
    if busy {
        message.push_str(
            "；端口可能被其他程序占用（QFIL / QPST / 串口助手 / 上一次刷机进程）。\
             请关闭占用程序后重试；仍失败请拔插设备重新进入 9008",
        );
    }
    message
}

fn connect(port: &str) -> Result<Conn, i32> {
    let transport = SerialPortTransport::new(None);
    let mut conn = Conn {
        port: port.to_string(),
        transport,
        cancelled: AtomicBool::new(false),
        payload: 8 * 1024 * 1024,
    };
    retry_open_port(port, |name| conn.transport.open(name))
        .map_err(|err| error_exit("transport", port_open_failure_message(err)))?;
    Ok(conn)
}

/// 从参数里取 VIP 认证材料（`--vip-digest` + `--vip-sign` 都有才算）。
///
/// 用途：OPPO / 一加等机型要求 **configure 之前**先过 VIP 签名验证，
/// 否则设备只回 `Only nop and sig tag can be recevied before authentication`。
///
/// 返回借用（`&str`）而不是克隆：这两个路径要一路传到 `configure_storage_with_vip`，
/// 用切片避免 `Box::leak` 那种为了拿 `'static` 而泄漏内存的做法。
/// 自定义小米签名（`--xiaomi-sign <文件>`）：读取并校验 256 字节长度。
fn xiaomi_signature_bytes(args: &[String]) -> Result<Option<Vec<u8>>, String> {
    let Some(path) = opt_string(args, "xiaomi-sign") else {
        return Ok(None);
    };
    let path = path.trim();
    if path.is_empty() {
        return Ok(None);
    }
    let bytes = std::fs::read(path).map_err(|e| format!("读取小米签名 {path} 失败：{e}"))?;
    if bytes.len() != kun_edl::xiaomi_sig::SIGNATURE_LENGTH {
        return Err(format!(
            "小米签名长度应为 {} 字节，实际 {} 字节",
            kun_edl::xiaomi_sig::SIGNATURE_LENGTH,
            bytes.len()
        ));
    }
    Ok(Some(bytes))
}

fn vip_auth(args: &[String]) -> Option<VipAuth<'_>> {
    let find = |name: &str| -> Option<&str> {
        let flag = format!("--{name}");
        args.iter()
            .position(|a| a == &flag)
            .and_then(|i| args.get(i + 1))
            .map(String::as_str)
    };
    let digest = find("vip-digest")?;
    let sign = find("vip-sign")?;
    Some(VipAuth {
        digest_path: digest,
        signature_path: sign,
    })
}

fn open_programmer(conn: &mut Conn, programmer: &str, skip_identity: bool, storage: kun_core::StorageType, vip: Option<VipAuth<'_>>, xiaomi_sig: Option<&[u8]>) -> Result<ShadowConfig, i32> {
    // 🔴 OPPO VIP 包**必须**跳过 Sahara 命令态身份查询（对齐 C++ EdlWorker：
    //    `uploadProgrammer(candidate, …, /*querySaharaIdentity=*/ !vipPackage.enabled, …)`，
    //    日志原话「Sahara 版本 N，VIP 模式跳过命令态查询，直接传输 Programmer」）。
    //    真机事故（2026-12-19，欧加 8Gen3 / SM8650 / 刷机通道.melf + Digest.elf + Sign.bin）：
    //    带 VIP 仍先进命令模式查设备信息，退出命令模式后传 Programmer 时设备 READ_DATA
    //    的 offset 反复倒退（offset=186488 / 已传 194996），触发请求流保护中止 →
    //    误报「连接失败」，随后自动 --resume 又白等 13 秒。直接进映像传输既避开该问题，
    //    也省掉命令查询的 5–7 秒。
    let skip_identity = skip_identity || vip.is_some();
    // 引导可以是单个 firehose 文件，也可以是 9008devprg 这类多镜像清单 XML。
    // 清单在开串口前就解析/校验完（缺镜像直接失败，不让设备卡在 Sahara）。
    let outcome = if is_programmer_xml(Path::new(programmer)) {
        let manifest = match sahara_xml::load(Path::new(programmer)) {
            Ok(m) => m,
            Err(err) => return Err(error_exit("sahara_xml", err.message)),
        };
        emit("log", serde_json::json!({
            "message": format!(
                "识别到 Sahara 多镜像引导清单：{}（{} 个镜像：{}）",
                Path::new(programmer).file_name().and_then(|n| n.to_str()).unwrap_or("programmer.xml"),
                manifest.images.len(),
                manifest.image_ids().iter().map(|id| id.to_string()).collect::<Vec<_>>().join(", ")
            )
        }));
        upload_sahara_images(
            &mut conn.transport,
            &manifest.images,
            manifest.programmer_image_id,
            !skip_identity,
            &conn.cancelled,
            log_callbacks(),
        )
    } else {
        upload_programmer(
            &mut conn.transport,
            Path::new(programmer),
            !skip_identity,
            &conn.cancelled,
            log_callbacks(),
        )
    };
    match outcome {
        Ok(outcome) => {
            let info = &outcome.device_info;
            emit(
                "device",
                serde_json::json!({
                    "serial": info.serial,
                    "hwid": info.hwid,
                    "msmId": info.msm_id,
                    "model": info.model,
                    "brand": info.brand,
                    "saharaVersion": info.sahara_version,
                    "storage": info.storage,
                    "storageBytes": info.storage_bytes,
                }),
            );
            // 内置兼容签名只对骁龙 888 及更早有效：把 Sahara 观测到的芯片线索交给
            // configure 阶段，新芯片 / 未知芯片跳过内置签名（不再盲试 5 个签名）。
            let chip_hint = kun_edl::chip::chip_code_from_device_info(
                &outcome.device_info.model,
                &outcome.device_info.msm_id,
            )
            .or_else(|| {
                let model = outcome.device_info.model.trim();
                if !model.is_empty() {
                    Some(model.to_string())
                } else {
                    let id = outcome.device_info.msm_id.trim();
                    if id.is_empty() { None } else { Some(id.to_string()) }
                }
            });
            match configure_storage_with_vip(
                &mut conn.transport,
                storage,
                &conn.cancelled,
                log_callbacks(),
                vip,
                xiaomi_sig,
                chip_hint.as_deref(),
            ) {
                Ok(configured) => {
                    // 配置完成：把 Sahara 身份与 configure 观测到的字库/芯片序列号/容量合并上报，
                    // 工作台信息网格在「发送引导」后立刻有值（不等 read-gpt 等无 result 的动作）。
                    let mut snapshot = outcome.device_info.clone();
                    merge_device_info(&mut snapshot, &configured.device_info);
                    if snapshot.brand.is_empty() && vip.is_some() {
                        snapshot.brand = "OPLUS".to_string();
                    }
                    emit_device_snapshot(&snapshot, &configured.device_info, configured.lun0_storage_bytes);
                    Ok(ShadowConfig {
                        lun0_storage_bytes: configured.lun0_storage_bytes,
                        maximum_payload: configured.maximum_payload,
                    })
                }
                Err(err) => {
                    // 🔴 OPPO VIP：认证失败后 programmer 只等 RAW Digest，已不在 XML 命令态；
                    //    重开端口再发 `<nop>` 只会重演 beta-19.17 的
                    //    "VIP img authentication failed" 级联，还会用「重连后设备未响应」
                    //    把真正的失败原因盖掉。对齐 C++ EdlWorker：initializeOplusVip 失败直接 fail。
                    if vip.is_some() {
                        return Err(error_exit("vip", format!("OPPO VIP 原生协议失败：{err}")));
                    }
                    // 认证被拒（如新芯片不支持内置兼容签名、或自定义签名被拒）不是
                    // 「引导后重新枚举」：重开端口再 configure 只会重复失败、把真因盖掉。
                    // 直接把认证提示交回给用户（去设置里换自定义签名）。
                    if kun_app::edl_session::is_auth_rejection(&err) {
                        return Err(error_exit("configure", err.message));
                    }
                    // 9008devprg 这类多镜像引导传完后，设备常常**重新枚举 USB**：
                    // 旧句柄还能写、但读不到任何东西，configure 只会报「等待
                    // Firehose ACK 超时」。重开端口（必要时按 9008 重新挑口）再
                    // 按「已在 Firehose」接管，比让用户手动重连一次友好得多。
                    emit("log", serde_json::json!({
                        "message": format!(
                            "Configure 未完成（{err}）；引导后设备可能已重新枚举，重开端口后按 Firehose 接管"
                        )
                    }));
                    if let Err(reopen) = reopen_after_bootstrap(conn) {
                        return Err(reopen);
                    }
                    match adopt_firehose(
                        &mut conn.transport,
                        storage,
                        &conn.cancelled,
                        log_callbacks(),
                    ) {
                        Ok(Some(adoption)) => {
                            emit("log", serde_json::json!({
                                "message": if adoption.already_configured {
                                    "重连成功：Firehose 存储已就绪，可直接读取分区表"
                                } else {
                                    "重连成功：已重新执行 Configure"
                                }
                            }));
                            let mut snapshot = outcome.device_info.clone();
                            merge_device_info(&mut snapshot, &adoption.outcome.device_info);
                            if snapshot.brand.is_empty() && vip.is_some() {
                                snapshot.brand = "OPLUS".to_string();
                            }
                            emit_device_snapshot(
                                &snapshot,
                                &adoption.outcome.device_info,
                                adoption.outcome.lun0_storage_bytes,
                            );
                            conn.payload = adoption.outcome.maximum_payload;
                            Ok(ShadowConfig {
                                lun0_storage_bytes: adoption.outcome.lun0_storage_bytes,
                                maximum_payload: adoption.outcome.maximum_payload,
                            })
                        }
                        Ok(None) => Err(error_exit(
                            "configure",
                            format!(
                                "Configure 失败且重连后设备未响应：{err}；\
                                 请确认引导文件与机型匹配，或长按电源键重启设备后重试"
                            ),
                        )),
                        Err(reopen_err) => Err(error_exit("configure", reopen_err)),
                    }
                }
            }
        }
        Err(err) => {
            if is_sahara_handshake_error(&err) {
                // F5：设备停在 Firehose 时 Sahara 只报超时，用户无从判断下一步。
                emit("log", serde_json::json!({
                    "message": "Sahara 握手失败：设备可能仍停在 Firehose（上次会话未重启），将尝试直接接管；仍失败请长按电源键重启设备后再进入 EDL"
                }));
                Err(error_exit("sahara", err))
            } else {
                // 已经收到过设备 Hello / 开始传引导后失败：设备在 Sahara 里，
                // 这时候再按 --resume 发 configure 只会白等超时，必须区分开。
                emit("log", serde_json::json!({
                    "message": format!("引导文件传输中断（{err}）：请长按电源键重启设备，重新进入 EDL 后再试")
                }));
                Err(error_exit("sahara_transfer", err))
            }
        }
    }
}

/// Sahara 失败是否属于「完全没等到设备引导」——只有这一类才可能是设备其实停在
/// Firehose（上一次会话未重启），上层才可以自动改用 `--resume` 去接管。
///
/// 收到过 Hello 之后（命令态查询 / 引导文件传输中途）的失败都说明设备正在 Sahara，
/// 此时 `--resume` 只会把 configure 灌进 Sahara 流里白等到超时。
fn is_sahara_handshake_error(err: &kun_core::Error) -> bool {
    err.message.contains("Hello")
}

/// 重开当前选中的串口。设备换口时由用户重新选择，避免把后续操作发给另一台设备。
fn reopen_after_bootstrap(conn: &mut Conn) -> Result<(), i32> {
    conn.transport.close();
    std::thread::sleep(Duration::from_millis(600));
    let port = conn.port.clone();
    retry_open_port(&port, |name| conn.transport.open(name)).map_err(|err| {
        error_exit(
            "transport",
            format!("引导后无法重开 {port}：{err}。如设备端口已变化，请重新扫描并选中该设备的端口，再重试。"),
        )
    })?;
    emit_log(&format!("串口已重开：{port}"));
    Ok(())
}

/// 设备已在 Firehose 状态时跳过 Sahara 握手，直接接管现有会话。
///
/// 这是「别的工具已经发过引导」的关键路径：先被动看端口有没有 Sahara 帧，
/// 没有就发 `<nop>` 探测现有 Firehose；只有探测失败才回退到 Sahara 引导。
/// 这样不会再向活着的 Firehose 会话写 Sahara 唤醒包，也不需要重新选引导文件。
fn ensure_firehose(conn: &mut Conn, args: &[String]) -> Result<ShadowConfig, i32> {
    let storage = storage_arg(args);
    // 自定义小米签名（--xiaomi-sign <256B 文件>）：只在设备要求认证时使用。
    let xiaomi_sig = match xiaomi_signature_bytes(args) {
        Ok(v) => v,
        Err(e) => return Err(error_exit("invalid_input", e)),
    };
    let xiaomi_ref = xiaomi_sig.as_deref();
    let shadow = |outcome: ConfigureOutcome| ShadowConfig {
        lun0_storage_bytes: outcome.lun0_storage_bytes,
        maximum_payload: outcome.maximum_payload,
    };

    if has_flag(args, "resume") {
        // 调用方已明确设备在 Firehose：不做 Sahara 探测，避免把唤醒包写进活会话。
        //
        // 🔴 带 VIP 时**不能**走 `configure_storage_with_vip`：它会调 `initialize_oplus_vip`，
        //    等于给**已认证**的会话重放一遍 RAW Digest。Digest 是 programmer 刚上传完、
        //    还在等签名分区表时的一次性握手包；认证后 programmer 只认 XML，收到 RAW
        //    字节会报 "Failed to read XML command"，把好会话打死。
        //    UI 的每个后续动作（第二次读分区、刷写、擦除…）都会带 `--resume` + VIP 参数，
        //    首轮认证成功后第二个动作就会踩到。
        //    对齐 C++ EdlWorker 直连接管分支：NOP 探活 → getstorageinfo；
        //    已配置（必然已认证）就直接复用，不重放 Digest，也不重发 configure。
        if vip_auth(args).is_some() {
            let adoption = adopt_firehose(
                &mut conn.transport,
                storage,
                &conn.cancelled,
                log_callbacks(),
            )
            .map_err(|err| error_exit("configure", err))?
            .ok_or_else(|| {
                error_exit(
                    "configure",
                    "Firehose 会话未响应（NOP 超时）：设备可能已重启或断开，请重新连接后再试",
                )
            })?;
            emit("log", serde_json::json!({
                "message": if adoption.already_configured {
                    "状态检测：设备已处于 Firehose 模式（VIP 会话已认证），直接复用"
                } else {
                    "状态检测：设备已处于 Firehose 模式，存储尚未就绪，已自动执行 Configure"
                }
            }));
            emit_adopted_snapshot(&adoption.outcome, true);
            conn.payload = adoption.outcome.maximum_payload;
            return Ok(shadow(adoption.outcome));
        }
        // 非 VIP：沿用「NOP 就绪 → configure」。
        let configured = configure_storage_with_vip(
            &mut conn.transport,
            storage,
            &conn.cancelled,
            log_callbacks(),
            None,
            xiaomi_ref,
            None,
        )
        .map_err(|err| error_exit("configure", err))?;
        emit_adopted_snapshot(&configured, false);
        conn.payload = configured.maximum_payload;
        return Ok(shadow(configured));
    }

    emit("log", serde_json::json!({ "message": "检测设备当前通信状态…" }));
    match probe_link_state(&mut conn.transport) {
        LinkState::Sahara => {
            emit("log", serde_json::json!({
                "message": "状态检测：设备处于 Sahara 模式，需要发送引导"
            }));
            let programmer = require_programmer(args, "设备处于 Sahara 模式")?;
            let config =
                open_programmer(conn, &programmer, has_flag(args, "skip-identity"), storage, vip_auth(args), xiaomi_ref)?;
            conn.payload = config.maximum_payload;
            Ok(config)
        }
        LinkState::SaharaEndTransfer => {
            emit("log", serde_json::json!({
                "message": "状态检测：Programmer 已传输，正在完成 Sahara 交接"
            }));
            match finish_pending_sahara_transfer(
                &mut conn.transport,
                &conn.cancelled,
                log_callbacks(),
            ) {
                Ok(()) => {
                    let configured = configure_storage_with_vip(
                        &mut conn.transport,
                        storage,
                        &conn.cancelled,
                        log_callbacks(),
                        vip_auth(args),
                        xiaomi_ref,
                        None,
                    )
                    .map_err(|err| error_exit("configure", err))?;
                    emit_adopted_snapshot(&configured, vip_auth(args).is_some());
                    conn.payload = configured.maximum_payload;
                    Ok(shadow(configured))
                }
                Err(err) => {
                    emit("log", serde_json::json!({
                        "message": format!("Sahara 交接失败：{err}；重开端口并回退到完整引导流程")
                    }));
                    let programmer = require_programmer(args, "Sahara 交接失败")?;
                    reopen_for_sahara(conn)?;
                    let config =
                        open_programmer(conn, &programmer, has_flag(args, "skip-identity"), storage, vip_auth(args), xiaomi_ref)?;
                    conn.payload = config.maximum_payload;
                    Ok(config)
                }
            }
        }
        LinkState::NotSahara => {
            match adopt_firehose(
                &mut conn.transport,
                storage,
                &conn.cancelled,
                log_callbacks(),
            ) {
                Ok(Some(adoption)) => {
                    emit("log", serde_json::json!({
                        "message": "状态检测：设备已处于 Firehose 模式，跳过引导传输"
                    }));
                    if adoption.already_configured {
                        emit("log", serde_json::json!({
                            "message": "Firehose 存储已配置，可直接读取分区表"
                        }));
                    } else {
                        emit("log", serde_json::json!({
                            "message": "Firehose 存储尚未就绪，已自动执行 Configure"
                        }));
                    }
                    emit_adopted_snapshot(&adoption.outcome, vip_auth(args).is_some());
                    conn.payload = adoption.outcome.maximum_payload;
                    Ok(shadow(adoption.outcome))
                }
                Ok(None) => {
                    emit("log", serde_json::json!({
                        "message": "Firehose 探测未响应（2s）：设备不在 Firehose 模式，切换为 Sahara 引导流程"
                    }));
                    let programmer = require_programmer(args, "设备未响应 Firehose NOP")?;
                    // 与 C++ 一致：重开端口丢掉探测残留，再按 Sahara 参数打开。
                    reopen_for_sahara(conn)?;
                    let config =
                        open_programmer(conn, &programmer, has_flag(args, "skip-identity"), storage, vip_auth(args), xiaomi_ref)?;
                    conn.payload = config.maximum_payload;
                    Ok(config)
                }
                Err(err) => Err(error_exit("configure", err)),
            }
        }
    }
}

/// 设备不在 Firehose 时，重开端口再走 Sahara（C++ `EdlWorker` 同样会 close/open）。
fn reopen_for_sahara(conn: &mut Conn) -> Result<(), i32> {
    conn.transport.close();
    std::thread::sleep(Duration::from_millis(220));
    let port = conn.port.clone();
    retry_open_port(&port, |name| conn.transport.open(name))
        .map_err(|err| error_exit("transport", port_open_failure_message(err)))
}

fn require_programmer(args: &[String], reason: &str) -> Result<String, i32> {
    opt_string(args, "programmer").ok_or_else(|| {
        error_exit(
            "invalid_input",
            format!(
                "{reason}，需要 --programmer 上传引导；若设备刚由其他工具发完引导，请等启动完成后重试"
            ),
        )
    })
}

/// 创建与设备协商结果一致的 FirehoseClient。
/// 所有维护命令都走这里，避免任何一条漏灌 payload 又把 8 MiB 请求发到串口。
fn firehose_for(conn: &mut Conn) -> FirehoseClient<'_, SerialPortTransport> {
    let mut fh = FirehoseClient::new(
        &mut conn.transport,
        &conn.cancelled,
        log_callbacks(),
    );
    fh.set_maximum_payload(conn.payload);
    fh
}

/// 带「整个任务」进度的 FirehoseClient。
///
/// 与 [`firehose_for`] 的唯一区别：每次底层进度回调（program/erase 每 ~100ms）
/// 除了发 `progress`（当前分区），还发 `totalProgress` 的 `fraction`。
/// `done` / `label` 用共享变量，循环每进入一个分区前更新。
fn firehose_for_with_total_progress<'a>(
    conn: &'a mut Conn,
    done_parts: Arc<AtomicUsize>,
    total_parts: usize,
    current_label: Arc<Mutex<String>>,
) -> FirehoseClient<'a, SerialPortTransport> {
    let callbacks = Callbacks::new()
        .with_log(|line| emit_log(line))
        .with_progress(move |done_bytes, total_bytes| {
            let done = done_parts.load(Ordering::Relaxed);
            let label = current_label.lock().map(|s| s.clone()).unwrap_or_default();
            // 小进度条也带上分区名，UI 显示「system 62%」
            emit("progress", serde_json::json!({
                "done": done_bytes,
                "total": total_bytes,
                "label": label,
            }));
            let fraction = if total_bytes > 0 {
                done_bytes as f64 / total_bytes as f64
            } else {
                0.0
            };
            emit_total_progress(done, total_parts, fraction, &label);
        });
    let mut fh = FirehoseClient::new(&mut conn.transport, &conn.cancelled, callbacks);
    fh.set_maximum_payload(conn.payload);
    fh
}

/// 把「已完成 VIP 认证」的会话状态带进新的 FirehoseClient 实例。
///
/// `ensure_firehose` 阶段（`configure_storage_with_vip`）已经完成 Digest → Verify →
/// Sign → SHA-256 → Configure 的完整认证；之后每条命令都会新建 FirehoseClient，
/// 这里只需 `resume_oplus_vip` 重新载入签名标签并标记 VIP 会话（与 C++ 接管现有
/// 会话的 `resumeOplusVip` 同义），**绝不能再次 `initialize_oplus_vip`**：
/// 给已认证会话重放 RAW Digest 会让 Programmer 把它当 XML 命令读，报
/// "Failed to read XML command" / VIP 验签失败（真机日志见 edl_session.rs）。
fn resume_vip_if_requested<T: kun_edl::transport::Transport>(
    fh: &mut FirehoseClient<'_, T>,
    args: &[String],
) -> Result<(), i32> {
    let (Some(digest), Some(_sign)) = (opt_string(args, "vip-digest"), opt_string(args, "vip-sign")) else {
        return Ok(());
    };
    fh.resume_oplus_vip(&digest);
    Ok(())
}

/// LUN 容量未知时解析 start_sector：NUM_DISK_SECTORS 形态一律 fail-closed；
/// 绝对扇区形态免容量，直接用解析值。
fn resolve_entry_sector(expression: &str, disk_sectors: Option<u64>, absolute_fallback: u64) -> Result<u64, String> {
    match disk_sectors {
        Some(capacity) => {
            // 纯数字 start_sector 是直接扇区地址，与 LUN 容量无关，直接解析。
            let trimmed = expression.trim().trim_end_matches('.');
            if let Ok(n) = trimmed.parse::<u64>() {
                return Ok(n);
            }
            // NUM_DISK_SECTORS±N 表达式需要容量参与求值（fail-closed）。
            resolve_sector_expression(expression, capacity)
                .ok_or_else(|| format!("无法解析 start_sector={expression}"))
        }
        None => {
            if expression
                .trim()
                .to_uppercase()
                .starts_with("NUM_DISK_SECTORS")
            {
                Err("LUN 容量未知，NUM_DISK_SECTORS 表达式无法解析（fail-closed，拒绝按 0 写入）".to_string())
            } else {
                Ok(absolute_fallback)
            }
        }
    }
}

struct ShadowConfig {
    lun0_storage_bytes: Option<u64>,
    #[allow(dead_code)]
    maximum_payload: u64,
}

/// 合并 Sahara 身份与 Firehose configure 阶段观测到的存储/芯片线索。
///
/// Sahara 身份在 VIP 包（跳过命令态查询）和 `--resume` 接管时是空的，
/// 这时由 configure / getstorageinfo 的 INFO 行补齐字库厂商、型号、芯片序列号与容量。
fn merge_device_info(identity: &mut kun_core::DeviceInfo, observed: &kun_core::DeviceInfo) {
    fn fill(dst: &mut String, src: &str) {
        if dst.is_empty() && !src.is_empty() {
            *dst = src.to_string();
        }
    }
    fill(&mut identity.serial, &observed.serial);
    fill(&mut identity.hwid, &observed.hwid);
    fill(&mut identity.msm_id, &observed.msm_id);
    fill(&mut identity.brand, &observed.brand);
    fill(&mut identity.sahara_version, &observed.sahara_version);
    fill(&mut identity.storage, &observed.storage);
    fill(&mut identity.storage_product, &observed.storage_product);
    fill(&mut identity.storage_vendor, &observed.storage_vendor);
    // 芯片型号：Sahara 认不出 MSM ID 时只剩一串十六进制，Firehose INFO 行里的
    // 芯片码展示名更可读，优先用观测值。
    if !observed.model.is_empty() {
        identity.model = observed.model.clone();
    }
    if identity.storage_bytes == 0 {
        identity.storage_bytes = observed.storage_bytes;
    }
}

/// 组装设备快照（`device` 事件的数据体，纯函数便于单测钉住字段落点）。
fn device_snapshot_json(
    identity: &kun_core::DeviceInfo,
    observed: &kun_core::DeviceInfo,
    lun0_bytes: Option<u64>,
) -> serde_json::Value {
    let pick = |a: &str, b: &str| if !a.is_empty() { a.to_string() } else { b.to_string() };
    let lun0 = lun0_bytes.filter(|&b| b > 0);
    let storage_bytes = lun0
        .or_else(|| (observed.storage_bytes > 0).then_some(observed.storage_bytes))
        .or_else(|| (identity.storage_bytes > 0).then_some(identity.storage_bytes))
        .unwrap_or(0);
    serde_json::json!({
        "serial": pick(&identity.serial, &observed.serial),
        "hwid": pick(&identity.hwid, &observed.hwid),
        "msmId": pick(&identity.msm_id, &observed.msm_id),
        "model": pick(&observed.model, &identity.model),
        "brand": identity.brand,
        "saharaVersion": pick(&identity.sahara_version, &observed.sahara_version),
        "storage": pick(&identity.storage, &observed.storage),
        "storageBytes": storage_bytes,
        "storageVendor": pick(&identity.storage_vendor, &observed.storage_vendor),
        "storageProduct": pick(&identity.storage_product, &observed.storage_product),
        "chipSerial": pick(&observed.serial, &identity.serial),
        "lun0Bytes": lun0,
    })
}

/// 向 UI 上报设备快照（`device` 事件）。
///
/// 工作台信息网格（品牌 / 芯片 / CPUID / 储存空间）靠这条事件实时回填：
/// 「发送引导」完成（configure 成功）后立刻更新，而不是等某个子命令的 `result`
/// —— `read-gpt` 这类动作根本没有 result 事件。
fn emit_device_snapshot(
    identity: &kun_core::DeviceInfo,
    observed: &kun_core::DeviceInfo,
    lun0_bytes: Option<u64>,
) {
    emit("device", device_snapshot_json(identity, observed, lun0_bytes));
}

/// `--resume` / 接管已有 Firehose 会话后上报设备快照（没有 Sahara 身份，全靠 Firehose 观测）。
fn emit_adopted_snapshot(outcome: &ConfigureOutcome, is_vip: bool) {
    let mut snapshot = kun_core::DeviceInfo::default();
    merge_device_info(&mut snapshot, &outcome.device_info);
    if snapshot.brand.is_empty() && is_vip {
        // OPPO VIP 包跳过 Sahara 命令态身份查询（否则引导传输会被设备中止），
        // 拿不到 oem_id；VIP 协议本身只用于欧加（OPPO/一加/realme）包。
        snapshot.brand = "OPLUS".to_string();
    }
    emit_device_snapshot(&snapshot, &outcome.device_info, outcome.lun0_storage_bytes);
}

fn storage_arg(args: &[String]) -> kun_core::StorageType {
    match opt_string(args, "storage").as_deref().map(str::to_ascii_lowercase).as_deref() {
        Some("emmc") => kun_core::StorageType::Emmc,
        _ => kun_core::StorageType::Ufs,
    }
}

// ------------------------------------------------------------------- edl 命令

fn run_edl(args: &[String]) -> i32 {
    let Some(sub) = args.first().map(String::as_str) else {
        eprintln!("缺少子命令：ping | ports | info | read-gpt | read-version | flash | reboot | reset");
        eprintln!("维护类：storage-info | chip-info | read | sample | erase-part | format-disk |");
        eprintln!("        erase-lun | write-gpt | baseband-backup | oem-unlock | check-bcb |");
        eprintln!("        clear-bcb | reboot-to | fdl-mi | factory-reset | vip");
        eprintln!("物理偏移（GPT 丢了也能用）：ro | wo | e  —— 见 --help");
        return 64;
    };
    let args = &args[1..];
    // 订阅闸门：破坏性动作先过权益校验（只读动作不拦）。
    // dry-run 只是打印计划、不碰设备，因此也放行。
    //
    // 顺序很重要：**缺 --yes 时先让处理器报「确认」**，不要用「需要订阅」把它盖掉。
    // 否则未登录用户跑 `edl flash` 只会看到订阅提示，看不到真正该先回答的
    // 「你确认要刷这台机器吗」。C++ 版同样是参数校验在前、`ensureLicensed` 在后。
    // 只有 `edl flash` 真正实现了 --dry-run（只打印计划、不碰设备）。
    // 以前对所有已授权子命令都因 --dry-run 跳过闸门，`erase-lun --lun 0 --yes --dry-run`
    // 会绕过订阅检查并真实擦写设备。这里只对白名单命令豁免。
    let dry_run_exempt = sub == "flash" && has_flag(args, "dry-run");
    if is_licensed_edl_subcommand(sub)
        && !dry_run_exempt
        && !(needs_yes_flag(sub) && !has_flag(args, "yes"))
        && !ensure_licensed(sub)
    {
        return LICENSE_EXIT_CODE;
    }
    match sub {
        "ping" => edl_ping(args),
        "vip" => edl_vip(args),
        "ports" => edl_ports(args),
        "info" => edl_info(args),
        "read-gpt" => edl_read_gpt(args),
        "read-version" => edl_read_version(args),
        "flash" => edl_flash(args),
        "reboot" => edl_reboot(args),
        "reset" => edl_reset(args),
        // ── 维护类（对应 C++ EDL 页「高级功能 ▾」那批条目）────────────────────
        "storage-info" => edl_storage_info(args),
        "chip-info" => edl_chip_info(args),
        "read" => edl_read_partition(args),
        "sample" => edl_sample_verify(args),
        "erase-part" => edl_erase_partitions(args),
        "format-disk" => edl_format_disk(args),
        "erase-lun" => edl_erase_lun(args),
        "write-gpt" => edl_write_gpt(args),
        "baseband-backup" => edl_baseband_backup(args),
        "oem-unlock" => edl_oem_unlock(args),
        "check-bcb" => edl_check_bcb(args),
        "clear-bcb" => edl_clear_bcb(args),
        "reboot-to" => edl_reboot_to(args),
        "fdl-mi" => edl_fdl_mi(args),
        "factory-reset" => edl_factory_reset(args),
        // ── 敏感分区读写（persist / modem 等，带强制备份 + 回读校验）──────────
        "sens-read" => edl_sens_read(args),
        "sens-write" => edl_sens_write(args),
        "sens-inspect" => edl_sens_inspect(args),
        // ── 物理偏移读写（GPT 被清空时唯一能救砖的路径）─────────────────────
        "ro" => edl_raw_read(args),
        "wo" => edl_raw_write(args),
        "e" => edl_raw_erase(args),
        other => {
            eprintln!("未知子命令：{other}");
            64
        }
    }
}

/// 设备已在 Firehose 状态时无法重新 Sahara 握手；直接向串口发 firehose reset XML，
/// 让设备重启回 Sahara/正常模式（真机实测有效）。不上传引导、不写任何分区。
fn edl_reset(args: &[String]) -> i32 {
    let Some(port) = opt_string(args, "port") else {
        return error_exit("invalid_input", "缺少 --port");
    };
    let baud = opt::<u32>(args, "baud").unwrap_or(921600);
    let mut conn = match serialport::new(&port, baud)
        .timeout(std::time::Duration::from_millis(1500))
        .open()
    {
        Ok(c) => c,
        Err(e) => return error_exit("serial", format!("打开 {} 失败：{}", port, e)),
    };
    // 设备卡在 Firehose 时通常仍在推送上次没读完的数据，端口缓冲满会让 write_all
    // 直接返回 0 字节（2026-11-28 真机实测）。先排空残留再写 reset，否则复位发不出去。
    const DRAIN_CHUNK: usize = 256 * 1024;
    const DRAIN_ROUNDS: usize = 256; // 上限 64 MiB，避免设备持续吐数据时死循环
    let mut drained = 0usize;
    for _ in 0..DRAIN_ROUNDS {
        let pending = match conn.bytes_to_read() {
            Ok(n) => n as usize,
            Err(_) => break,
        };
        if pending == 0 {
            break;
        }
        let mut scratch = vec![0u8; pending.min(DRAIN_CHUNK)];
        match conn.read(&mut scratch) {
            Ok(0) => break,
            Ok(n) => drained += n,
            Err(_) => break,
        }
    }
    if drained > 0 {
        emit("log", serde_json::json!({
            "message": format!("复位前已排空串口残留 {drained} 字节")
        }));
    }
    let xml = br#"<?xml version="1.0" encoding="UTF-8"?><data><power value="reset" /></data>"#;
    if let Err(e) = conn.write_all(xml) {
        return error_exit("serial", format!("发送 reset 失败：{}", e));
    }
    let mut buf = [0u8; 512];
    let mut response = String::new();
    let _ = conn.read(&mut buf).map(|n| response.push_str(&String::from_utf8_lossy(&buf[..n])));
    emit("edlReset", serde_json::json!({ "port": port, "sent": "firehose power=reset", "response": response }));
    0
}

/// OPPO VIP 验证：连接 → Sahara 引导 → Firehose configure → VIP 五步序列。
fn edl_vip(args: &[String]) -> i32 {
    let Some(port) = opt_string(args, "port") else {
        return error_exit("invalid_input", "缺少 --port");
    };
    let Some(digest) = opt_string(args, "digest") else {
        return error_exit("invalid_input", "缺少 --digest <VIP Digest 文件>");
    };
    let Some(sign) = opt_string(args, "sign") else {
        return error_exit("invalid_input", "缺少 --sign <VIP Sign 文件>");
    };
    let mut full = args.to_vec();
    full.push("--vip-digest".into());
    full.push(digest.clone());
    full.push("--vip-sign".into());
    full.push(sign.clone());
    match connect(&port) {
        Ok(mut conn) => match ensure_firehose(&mut conn, &full) {
            Ok(_) => {
                let mut fh = firehose_for(&mut conn);
                match resume_vip_if_requested(&mut fh, &full) {
                    Ok(()) => {
                        emit("result", serde_json::json!({ "vip": true, "verified": true, "digest": digest, "sign": sign }));
                        0
                    }
                    Err(code) => code,
                }
            }
            Err(code) => code,
        },
        Err(code) => code,
    }
}

/// 枚举可用串口，供 UI 的「串口」下拉真实填充（不再写死 COM3/COM12）。
fn edl_ports(_args: &[String]) -> i32 {
    match serialport::available_ports() {
        Ok(infos) => {
            let ports: Vec<_> = infos
                .iter()
                .map(|i| {
                    serde_json::json!({
                        "name": i.port_name,
                        "type": format!("{:?}", i.port_type),
                    })
                })
                .collect();
            emit("edlPorts", serde_json::json!({ "ports": ports }));
            0
        }
        Err(e) => error_exit("serial", e),
    }
}

fn edl_ping(args: &[String]) -> i32 {
    let Some(port) = opt_string(args, "port") else {
        return error_exit("invalid_input", "缺少 --port");
    };
    // ping 只验证端口能否打开 + Sahara 握手（Programmer 可选）
    let programmer = opt_string(args, "programmer");
    match connect(&port) {
        Ok(mut conn) => {
            if let Some(programmer) = programmer {
                let (storage, skip_identity) = (storage_arg(args), has_flag(args, "skip-identity"));
                let xiaomi_sig = match xiaomi_signature_bytes(args) {
                    Ok(v) => v,
                    Err(e) => return error_exit("invalid_input", e),
                };
                match open_programmer(&mut conn, &programmer, skip_identity, storage, vip_auth(args), xiaomi_sig.as_deref()) {
                    Ok(config) => {
                        emit("result", serde_json::json!({
                            "pong": true,
                            "lun0StorageBytes": config.lun0_storage_bytes,
                        }));
                        0
                    }
                    Err(code) => code,
                }
            } else {
                emit("result", serde_json::json!({ "pong": true, "note": "端口可打开（未做 Sahara 握手）" }));
                0
            }
        }
        Err(code) => code,
    }
}

fn edl_info(args: &[String]) -> i32 {
    let Some(port) = opt_string(args, "port") else {
        return error_exit("invalid_input", "缺少 --port");
    };
    match connect(&port) {
        Ok(mut conn) => {
            match ensure_firehose(&mut conn, args) {
                Ok(config) => {
                    let mut fh = firehose_for(&mut conn);
                    if let Err(code) = resume_vip_if_requested(&mut fh, args) { return code; }
                    match fh.ping(5_000) {
                        Ok(()) => emit("result", serde_json::json!({
                            "pong": true,
                            "lun0StorageBytes": config.lun0_storage_bytes,
                        })),
                        Err(err) => emit("result", serde_json::json!({
                            "pong": false,
                            "warning": err.to_string(),
                        })),
                    }
                    0
                }
                Err(code) => code,
            }
        }
        Err(code) => code,
    }
}

/// 解析 read-gpt 的 LUN 范围与扇区大小，独立成纯函数便于回归测试。
fn read_gpt_options(args: &[String]) -> (Vec<u32>, u32) {
    // 🔴 2026-12-13 用户要求：自动读 LUN0-5，**有 6/7 再继续读**。
    //    固定 0..=6 会对只有 6 个 LUN 的设备多发两次必然失败的读，
    //    白白拖慢读表、还会刷「LUN6 无数据」的噪音日志。
    //    这里只给「起始范围」，实际读多少由运行时探测决定（见 read_gpt_lun_plan）。
    let explicit_lun = opt::<u32>(args, "lun");
    let luns = if has_flag(args, "all-luns") || explicit_lun.is_none() {
        (0..=5).collect()
    } else {
        vec![explicit_lun.unwrap_or(0)]
    };
    // eMMC 512B，UFS 4096B；坏掉的固定 4096 默认会把 eMMC GPT 读错。
    let sector = opt(args, "sector-size")
        .unwrap_or(if matches!(storage_arg(args), kun_core::StorageType::Emmc) { 512 } else { 4096 });
    (luns, sector)
}

/// 读表时的 LUN 探测计划。
///
/// ## 用户要求（2026-12-13）
///
/// 「自动读取分区 LUN0-5，如果有 6/7 自动读取」—— 即：
///   · 常规读 LUN 0..=5；
///   · 如果 LUN6（或 7）能读出数据，就把它也纳入。
///
/// ## 为什么不是固定 0..=7
///
/// 大多数设备只有 6 个 LUN（UFS LU0-LU5）。固定读 0..=7 会对
/// 不存在的 LUN 多发两次必然失败的读：既拖慢读表（每次失败都要等
/// Firehose 超时），又会刷出「LUN6 无数据 / LUN7 无数据」的噪音日志，
/// 用户以为设备有问题。
///
/// ## 怎么判断「有没有 LUN6」
///
/// 读 LUN6 的 GPT 头：能解析出分区且分区数 > 0 → 设备有这个 LUN。
/// 读失败 / 解析失败 / 分区数为 0 → 没有（这很正常，不算错误）。
fn read_gpt_lun_plan(base: &[u32], extended_max: u32) -> Vec<u32> {
    let mut plan: Vec<u32> = base.to_vec();
    // base 已经是 0..=5 时，再探测 6 与 7；base 是单 LUN（脚本显式指定）则不扩展。
    if base.len() > 1 {
        for extra in 6..=extended_max {
            plan.push(extra);
        }
    }
    plan
}

fn edl_read_gpt(args: &[String]) -> i32 {
    let Some(port) = opt_string(args, "port") else {
        return error_exit("invalid_input", "缺少 --port");
    };
    let (base_luns, sector_size) = read_gpt_options(args);
    let all_luns = base_luns.len() > 1;
    let output = opt_string(args, "output");
    // 2026-12-20：全部 LUN 的解析结果落盘路径（UI 任务结束后重放兜底，防事件流丢包空表）。
    let gpt_json = opt_string(args, "gpt-json");

    let run = || -> Result<i32, i32> {
        let mut conn = connect(&port)?;
        let config = ensure_firehose(&mut conn, args)?;
        let mut fh = firehose_for(&mut conn);
        resume_vip_if_requested(&mut fh, args)?;
        // 主 GPT 从每个 LUN 的 LBA 0 起：eMMC（512B 扇区）34 个扇区、UFS（4096B 扇区）6 个扇区。
        // 🔴 2026-12-20 真机日志（欧加 8Gen3 VIP）：写死 34 会被 Digest 权限表拒绝
        //    （PrimaryGPT 只授权 num=6）——设备报 `read on PrimaryGPT:0:34 not allowed
        //    on external network`。必须按扇区大小算，与 C++ `gptSectors` 同口径。
        //
        // 🔴 2026-12-13 用户要求：自动读 LUN0-5，**有 6/7 再继续**。
        //    读法：先把 0..=5 读完；如果这些 LUN 读到了数据，再去探测 6/7
        //    —— 有数据的把分区也纳入，没有的（正常情况）安静跳过，不刷噪音日志。
        let sectors = kun_storage::gpt::primary_gpt_sector_count(sector_size);
        let mut ok_count = 0usize;
        let mut last_error = String::new();
        // 记录每个 LUN 读到多少分区，供最后汇总成「分区 LUN0-6」一句话。
        let mut per_lun: Vec<(u32, u32)> = Vec::new();
        // 全 LUN 的分区 JSON（最后发一条 gptAll + 落盘 --gpt-json）。
        let mut gpt_luns: Vec<serde_json::Value> = Vec::new();

        // 读一个 LUN 的 GPT，返回 (分区列表, 原始数据)
        // 🔴 闭包要 mut：它捕获并修改 last_error。
        let mut read_lun = |fh: &mut kun_edl::firehose::FirehoseClient<
            '_,
            kun_edl::serial::SerialPortTransport,
        >,
                         current: u32|
         -> (Vec<serde_json::Value>, Option<Vec<u8>>) {
            let data = match fh.read_to_byte_array(0, sectors, current, sector_size, "", "") {
                Ok(d) => d,
                Err(e) => {
                    last_error = e.to_string();
                    return (Vec::new(), None);
                }
            };
            let gpt = match kun_storage::gpt::parse_gpt(&data, sector_size, current) {
                Ok(g) => g,
                Err(e) => {
                    last_error = e.to_string();
                    return (Vec::new(), None);
                }
            };
            let partitions: Vec<serde_json::Value> = gpt
                .iter()
                .map(|p| {
                    serde_json::json!({
                        "name": p.name,
                        "typeGuid": p.type_guid,
                        "uniqueGuid": p.unique_guid,
                        "firstLba": p.first_lba,
                        "lastLba": p.last_lba,
                        "attributes": p.attributes,
                        "lun": p.lun,
                    })
                })
                .collect();
            (partitions, Some(data))
        };

        // ① 基础范围：LUN0-5（脚本显式指定 --lun 时只有那一个）
        for current in &base_luns {
            let current = *current;
            let (partitions, data) = read_lun(&mut fh, current);
            let n = partitions.len();
            if n == 0 {
                // 空 LUN 正常（设备本来可能没有该分区组），不刷「失败」日志吓人。
                per_lun.push((current, 0));
                continue;
            }
            let part_value = serde_json::Value::Array(partitions);
            emit("gpt", serde_json::json!({ "lun": current, "partitions": part_value.clone(), "sectorSize": sector_size }));
            gpt_luns.push(serde_json::json!({ "lun": current, "partitions": part_value }));
            per_lun.push((current, n as u32));
            if let (Some(data), Some(output)) = (data, &output) {
                let path = if all_luns { format!("{output}.lun{current}") } else { output.clone() };
                if let Err(e) = std::fs::write(&path, &data) {
                    return Err(error_exit("io", e));
                }
                emit("log", serde_json::json!({ "message": format!("LUN {current} GPT 原始数据已写入 {path}") }));
            }
            ok_count += 1;
        }

        // ② 扩展探测：LUN6 / LUN7 —— 只在基础范围读到了数据时才探。
        //
        //    有数据 → 纳入分区表；没有 → 安静跳过（这是绝大多数设备的常态）。
        if all_luns && ok_count > 0 {
            for extra in 6..=7u32 {
                let (partitions, data) = read_lun(&mut fh, extra);
                let n = partitions.len();
                if n == 0 {
                    // 没有这个 LUN：正常，不算失败、不刷日志。
                    continue;
                }
                let part_value = serde_json::Value::Array(partitions);
                emit("gpt", serde_json::json!({ "lun": extra, "partitions": part_value.clone(), "sectorSize": sector_size }));
                gpt_luns.push(serde_json::json!({ "lun": extra, "partitions": part_value }));
                per_lun.push((extra, n as u32));
                if let (Some(data), Some(output)) = (data, &output) {
                    let path = format!("{output}.lun{extra}");
                    if let Err(e) = std::fs::write(&path, &data) {
                        return Err(error_exit("io", e));
                    }
                    emit("log", serde_json::json!({ "message": format!("LUN {extra} GPT 原始数据已写入 {path}") }));
                }
                ok_count += 1;
            }
        }

        if ok_count == 0 {
            return Err(error_exit("gpt", format!("所有 LUN 均读取失败：{last_error}")));
        }
        // 全 LUN 汇总（2026-12-20）：一条 `gptAll` 事件 + 落盘 `--gpt-json`。
        // 逐 LUN 的 gpt 事件 + 这条 + 文件三路兜底，界面表格不会再因为漏一条事件而空着。
        if !gpt_luns.is_empty() {
            let doc = serde_json::json!({ "sectorSize": sector_size, "luns": gpt_luns });
            emit("gptAll", doc.clone());
            if let Some(path) = &gpt_json {
                if let Some(parent) = std::path::Path::new(path).parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                if let Err(e) = std::fs::write(path, serde_json::to_string(&doc).unwrap_or_default()) {
                    emit("log", serde_json::json!({ "message": format!("GPT 汇总写入失败：{e}") }));
                }
            }
        }
        // 容量（若有）一并报告
        if let Some(bytes) = config.lun0_storage_bytes {
            emit("log", serde_json::json!({ "message": format!("LUN0 容量 {} 字节", bytes) }));
        }
        // 汇总成一句：有数据就说「分区 LUN0-6」，一个分区都没读到就说「分区无数据」。
        // 用户不想看 7 行「LUN x 读取失败/跳过」，只想知道到底读到没有。
        let summary = summarize_partition_luns(&per_lun);
        emit("log", serde_json::json!({ "message": summary }));
        Ok(0)
    };
    match run() {
        Ok(code) => code,
        Err(code) => code,
    }
}

/// 把「每个 LUN 读到几个分区」汇总成一句人话。
///
/// 用户要求的确切措辞：读到多个就写 `分区 LUN0-6`，一个都没有就写 `分区无数据`。
/// 连续 LUN 压成区间，不连续的逐个列出（`LUN0,2`），避免出现 `LUN0-0` 这种。
fn summarize_partition_luns(per_lun: &[(u32, u32)]) -> String {
    let non_empty: Vec<(u32, u32)> = per_lun.iter().copied().filter(|(_, n)| *n > 0).collect();
    if non_empty.is_empty() {
        return "分区无数据".to_string();
    }
    let luns: Vec<u32> = non_empty.iter().map(|(l, _)| *l).collect();
    let total: u32 = non_empty.iter().map(|(_, n)| *n).sum();
    let range = if luns.windows(2).all(|w| w[1] == w[0] + 1) {
        if luns.len() == 1 {
            format!("LUN{}", luns[0])
        } else {
            format!("LUN{}-{}", luns[0], luns[luns.len() - 1])
        }
    } else {
        format!("LUN{}", luns.iter().map(u32::to_string).collect::<Vec<_>>().join(","))
    };
    format!("分区 {range}：共 {total} 个分区")
}

/// A/B 通刷任务：把单槽镜像原样写到另一个槽位（GPT 里该槽位的扇区）。
struct AbMirror {
    label: String,
    filename: String,
    source_path: String,
    lun: u32,
    start_sector: u64,
    sector_count: u64,
}

/// 计算 `--ab-flash`（界面「A/B通刷」勾选）的补写清单。
///
/// 背景（2026-12-20 用户反馈「EDL 需要有 AB 分区通刷」）：ColorOS 的 rawprogram 包
/// 里有些分区只带了一个槽位的镜像（例如只有 `boot_a`），刷完另一个槽位（`boot_b`）
/// 还是旧内容。这里按设备 GPT 里另一槽分区的 `first_lba / 扇区数` 补写同一份镜像：
///   · 包里已经带了另一槽镜像 → 不重复写；
///   · GPT 里没有另一槽分区 / 容量不够 → 跳过并给出提示。
fn plan_ab_mirrors(
    fh: &mut FirehoseClient<'_, SerialPortTransport>,
    entries: &[&kun_storage::rawprogram::RawProgramEntry],
    sector_size: u32,
) -> (Vec<AbMirror>, Vec<String>) {
    let mut notes: Vec<String> = Vec::new();
    let mut jobs: Vec<AbMirror> = Vec::new();
    let present: std::collections::HashSet<String> =
        entries.iter().map(|e| e.label.to_ascii_lowercase()).collect();
    let mut luns: std::collections::BTreeSet<u32> = entries.iter().map(|e| e.lun).collect();
    luns.insert(0);
    let mut gpt: Vec<kun_core::PartitionInfo> = Vec::new();
    for lun in luns {
        match fetch_partitions(fh, lun, sector_size) {
            Ok(parts) => gpt.extend(parts),
            Err(e) => notes.push(format!("A/B 通刷：LUN {lun} 分区表读不到（{e}），该 LUN 不做通刷")),
        }
    }
    for entry in entries {
        let label = entry.label.as_str();
        let lower = label.to_ascii_lowercase();
        let partner_suffix = if lower.ends_with("_a") {
            "_b"
        } else if lower.ends_with("_b") {
            "_a"
        } else {
            continue;
        };
        let stem = &label[..label.len() - 2];
        let partner = format!("{stem}{partner_suffix}");
        if present.contains(&partner.to_ascii_lowercase()) {
            continue;
        }
        let Some(part) = gpt.iter().find(|p| p.name.eq_ignore_ascii_case(&partner)) else {
            notes.push(format!("A/B 通刷：GPT 里没有 {partner}，跳过 {label} 的通刷"));
            continue;
        };
        if part.sector_count() < entry.sector_count {
            notes.push(format!(
                "A/B 通刷：{partner} 容量不够（{} < {} 扇区），跳过",
                part.sector_count(),
                entry.sector_count
            ));
            continue;
        }
        jobs.push(AbMirror {
            label: part.name.clone(),
            filename: entry.filename.clone(),
            source_path: entry.source_path.clone(),
            lun: part.lun,
            start_sector: part.first_lba,
            sector_count: entry.sector_count,
        });
    }
    (jobs, notes)
}

fn parse_image_jobs(args: &[String]) -> Result<Vec<(String, String)>, i32> {
    let mut jobs: Vec<(String, String)> = Vec::new();
    let mut index = 0usize;
    while index < args.len() {
        if args[index] == "--image" {
            let Some(spec) = args.get(index + 1) else {
                return Err(error_exit("invalid_input", "--image 缺少参数，格式：分区名=镜像路径"));
            };
            let Some((name, path)) = spec.split_once('=') else {
                return Err(error_exit(
                    "invalid_input",
                    format!("--image 参数格式不对（应为 分区名=镜像路径）：{spec}"),
                ));
            };
            let name = name.trim();
            let path = path.trim();
            if name.is_empty() || path.is_empty() {
                return Err(error_exit(
                    "invalid_input",
                    format!("--image 参数格式不对（应为 分区名=镜像路径）：{spec}"),
                ));
            }
            if jobs.iter().any(|(n, _)| n.eq_ignore_ascii_case(name)) {
                return Err(error_exit("invalid_input", format!("--image 重复指定了分区 {name}")));
            }
            jobs.push((name.to_string(), path.to_string()));
            index += 2;
        } else {
            index += 1;
        }
    }
    Ok(jobs)
}

/// `edl flash --image 分区名=镜像路径 [...]`：按设备 GPT 定位分区，只写指定镜像。
///
/// 用于界面勾选分区行（可双击换镜像）后单刷一个/几个 img，不要求 rawprogram 包。
fn edl_flash_images(args: &[String], port: &str, jobs: &[(String, String)]) -> i32 {
    if has_flag(args, "dry-run") {
        for (name, path) in jobs {
            emit("plan", serde_json::json!({ "partition": name, "image": path }));
        }
        emit("result", serde_json::json!({
            "dryRun": true,
            "entries": jobs.len(),
        }));
        return 0;
    }
    let run = || -> Result<i32, i32> {
        let (mut conn, sector_size, _) = open_edl(port, args)?;
        let mut table: Vec<kun_core::PartitionInfo> = Vec::new();
        {
            let mut fh = firehose_for(&mut conn);
            resume_vip_if_requested(&mut fh, args)?;
            for lun in target_luns(args) {
                if let Ok(parts) = fetch_partitions(&mut fh, lun, sector_size) {
                    table.extend(parts);
                }
            }
        }
        if table.is_empty() {
            return Err(error_exit("gpt", "读取设备分区表失败，无法定位要写入的分区"));
        }
        // 先把所有作业校验完再动手：分区必须存在、镜像必须存在且不超分区容量。
        let mut resolved: Vec<(kun_core::PartitionInfo, std::path::PathBuf, u64, String)> = Vec::new();
        for (name, path) in jobs {
            let Some(part) = table.iter().find(|p| p.name.eq_ignore_ascii_case(name)).cloned() else {
                return Err(error_exit("partition", format!("设备分区表里没有分区 {name}")));
            };
            let file_path = std::path::PathBuf::from(path);
            let meta = std::fs::metadata(&file_path)
                .map_err(|e| error_exit("io", format!("读取镜像 {} 失败：{e}", file_path.display())))?;
            if !meta.is_file() || meta.len() == 0 {
                return Err(error_exit("io", format!("镜像为空或不是文件：{}", file_path.display())));
            }
            let capacity = part.sector_count().saturating_mul(sector_size as u64);
            if capacity > 0 && meta.len() > capacity {
                return Err(error_exit(
                    "size",
                    format!(
                        "镜像 {} 大小 {} 字节，超过分区 {} 的容量 {} 字节",
                        file_path.display(),
                        meta.len(),
                        part.name,
                        capacity
                    ),
                ));
            }
            resolved.push((part, file_path, meta.len(), name.clone()));
        }
        let total_parts = resolved.len();
        emit_total_progress(0, total_parts, 0.0, "");
        let done_parts = Arc::new(AtomicUsize::new(0));
        let current_label = Arc::new(Mutex::new(String::new()));
        let mut fh = firehose_for_with_total_progress(
            &mut conn,
            done_parts.clone(),
            total_parts,
            current_label.clone(),
        );
        if opt_string(args, "vip-digest").is_some() {
            fh.resume_oplus_vip(&opt_string(args, "vip-digest").unwrap_or_default());
        }
        let mut flashed: Vec<String> = Vec::new();
        for (part, file_path, input_size, _requested) in resolved {
            let filename = file_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("image.img")
                .to_string();
            emit("log", serde_json::json!({
                "message": format!(
                    "写入 {} → LUN {} 起始扇区 {}（{} 扇区，{} 字节）",
                    part.name, part.lun, part.first_lba, part.sector_count(), input_size
                ),
            }));
            if let Ok(mut label) = current_label.lock() {
                *label = part.name.clone();
            }
            emit_total_progress(done_parts.load(Ordering::Relaxed), total_parts, 0.0, &part.name);
            let mut file = std::fs::File::open(&file_path)
                .map_err(|e| error_exit("io", format!("打开 {} 失败：{e}", file_path.display())))?;
            fh.program(
                &mut file,
                input_size,
                part.first_lba,
                part.sector_count(),
                part.lun,
                sector_size,
                &part.name,
                &filename,
            )
            .map_err(|e| error_exit("program", e))?;
            let done = done_parts.fetch_add(1, Ordering::Relaxed) + 1;
            emit_total_progress(done, total_parts, 0.0, "");
            flashed.push(part.name);
        }
        emit_total_progress(total_parts, total_parts, 1.0, "");

        let mut rebooted = false;
        if has_flag(args, "reboot") {
            let reboot_note = match fh.reboot(false) {
                Ok(acked) => {
                    rebooted = true;
                    if acked { "已重启到系统".to_string() } else { "已提交重启（未收到 ACK）".to_string() }
                }
                Err(e) => format!("刷写已完成，但自动重启失败（{e}）—— 请手动重启设备"),
            };
            emit("log", serde_json::json!({ "message": reboot_note }));
        }
        emit("result", serde_json::json!({
            "flashed": true,
            "entries": flashed.len(),
            "partitions": flashed,
            "rebooted": rebooted,
        }));
        Ok(0)
    };
    run().unwrap_or_else(|code| code)
}

fn edl_flash(args: &[String]) -> i32 {
    let Some(port) = opt_string(args, "port") else {
        return error_exit("invalid_input", "缺少 --port");
    };
    let sector_size: u32 = match opt_parsed::<u32>(args, "sector-size") {
        Ok(Some(v)) if v >= 512 => v,
        Ok(None) => 4096,
        Ok(Some(v)) => return error_exit("invalid_input", format!("--sector-size 非法：{v}")),
        Err(e) => return error_exit("invalid_input", e),
    };
    let dry_run = has_flag(args, "dry-run");
    let erase = has_flag(args, "erase");
    if !dry_run && !has_flag(args, "yes") {
        emit("error", serde_json::json!({
            "kind": "invalid_input",
            "message": "刷写是破坏性操作：确认无误后加 --yes；或先用 --dry-run 看计划",
        }));
        return 64;
    }
    let image_jobs = match parse_image_jobs(args) {
        Ok(jobs) => jobs,
        Err(code) => return code,
    };
    if !image_jobs.is_empty() {
        return edl_flash_images(args, &port, &image_jobs);
    }
    let Some(package) = opt_string(args, "package") else {
        return error_exit("invalid_input", "缺少 --package");
    };

    // 1) 发现并解析包
    let discovered = match rawprogram::discover(&package) {
        Ok(d) => d,
        Err(err) => return error_exit("package", err),
    };
    emit("log", serde_json::json!({
        "message": format!("发现 {} 个 rawprogram XML（目录 {}）", discovered.paths.len(), discovered.used_directory),
    }));
    let plan = match rawprogram::parse(&discovered.paths) {
        Ok(plan) => plan,
        Err(err) => return error_exit("package", err),
    };

    // 2) dry-run：只输出计划
    let report = rawprogram::inspect(&plan, sector_size);
    if !report.is_ok() {
        emit("error", serde_json::json!({
            "kind": "precheck_failed",
            "message": report.error_text().unwrap_or_else(|| "预检失败".to_string()),
        }));
        return 2;
    }
    // 保数据（--keep-data）：跳过 userdata / metadata。跨版本刷机开这个可能起不来，
    // 所以只在用户显式要求时才过滤，且每条跳过都写日志（不能让用户以为刷干净了）。
    let keep_data = has_flag(args, "keep-data");
    let kept: Vec<String> = ["userdata", "metadata"].to_vec().into_iter().map(str::to_string).collect();
    let skipped_by_keep: Vec<String> = if keep_data {
        plan.entries
            .iter()
            .filter(|e| kept.iter().any(|k| e.label.eq_ignore_ascii_case(k)))
            .map(|e| e.label.clone())
            .collect()
    } else {
        Vec::new()
    };
    if keep_data {
        for name in &skipped_by_keep {
            emit("log", serde_json::json!({
                "message": format!("保数据：跳过 {name}（不清用户数据）"),
            }));
        }
    }
    let entries: Vec<&kun_storage::rawprogram::RawProgramEntry> = plan
        .entries
        .iter()
        .filter(|e| !keep_data || !kept.iter().any(|k| e.label.eq_ignore_ascii_case(k)))
        .collect();
    for entry in &entries {
        emit("plan", serde_json::json!({
            "filename": entry.filename,
            "startSector": entry.start_sector_expression,
            "lun": entry.lun,
            "sectors": entry.sector_count,
            "sparse": entry.sparse,
            "dynamicSuper": entry.dynamic_super,
        }));
    }
    if dry_run {
        emit("result", serde_json::json!({
            "dryRun": true,
            "entries": entries.len(),
            "skippedKeepData": skipped_by_keep,
            "warnings": plan.warnings,
        }));
        return 0;
    }

    // 3) 连接设备
    let run = || -> Result<i32, i32> {
        let mut conn = connect(&port)?;
        let config = ensure_firehose(&mut conn, args)?;

        // 4) 逐 LUN 容量（NUM_DISK_SECTORS 解析用）；LUN0 已知时复用；未知时仅影响表达式条目
        let need_luns: std::collections::BTreeSet<u32> = plan
            .entries
            .iter()
            .map(|e| e.lun)
            .chain(plan.erase_only_entries.iter().map(|e| e.lun))
            .collect();
        let mut lun_sector_counts: std::collections::BTreeMap<u32, Option<u64>> = std::collections::BTreeMap::new();
        // 4.5) A/B 通刷（--ab-flash）：包里只有单槽镜像时，按设备 GPT 的另一槽分区补写同一份。
        let mut ab_jobs: Vec<AbMirror> = Vec::new();
        {
            let mut fh = firehose_for(&mut conn);
            resume_vip_if_requested(&mut fh, args)?;
            for lun in need_luns {
                let bytes = if lun == 0 {
                    config.lun0_storage_bytes
                } else {
                    fh.get_storage_info(lun).ok().filter(|&b| b > 0)
                };
                lun_sector_counts.insert(lun, bytes.map(|b| b / sector_size as u64));
            }
            if has_flag(args, "ab-flash") {
                let ab_writable: Vec<&kun_storage::rawprogram::RawProgramEntry> = entries
                    .iter()
                    .copied()
                    .filter(|e| !e.filename.is_empty())
                    .collect();
                let (jobs, notes) = plan_ab_mirrors(&mut fh, &ab_writable, sector_size);
                for note in &notes {
                    emit("log", serde_json::json!({ "message": note }));
                }
                ab_jobs = jobs;
            }
        }

        // 5) 逐条写入
        //
        // 🔴 双进度条的数据源（2026-12-13 / 12-15 用户反馈「进度条很奇怪」）：
        //    · progress 事件 = 当前分区内的字节进度（小进度条）；
        //    · totalProgress 事件 = 已完成分区 + 当前分区 fraction（大进度条）。
        //    任务一开始先发 0/N，大进度条立刻出现；之后每 100ms 跟着写入进度走，
        //    不再「刷完一个分区才跳一下」。
        let writable: Vec<&kun_storage::rawprogram::RawProgramEntry> = entries
            .iter()
            .copied()
            .filter(|e| !e.filename.is_empty())
            .collect();
        let total_parts = writable.len() + ab_jobs.len();
        if total_parts > 0 {
            emit_total_progress(0, total_parts, 0.0, "");
        }
        let done_parts = Arc::new(AtomicUsize::new(0));
        let current_label = Arc::new(Mutex::new(String::new()));
        let mut fh = firehose_for_with_total_progress(
            &mut conn,
            done_parts.clone(),
            total_parts,
            current_label.clone(),
        );
        // 若前面已初始化 VIP，这里需重新载入签名身份表（新 FirehoseClient 实例）。
        if opt_string(args, "vip-digest").is_some() {
            fh.resume_oplus_vip(&opt_string(args, "vip-digest").unwrap_or_default());
        }
        for entry in &writable {
            let capacity = lun_sector_counts.get(&entry.lun).copied().flatten();
            let sectors = resolve_entry_sector(&entry.start_sector_expression, capacity, entry.start_sector)
                .map_err(|e| error_exit("sector_expression", format!("{}: {e}", entry.filename)))?;
            let file_path = Path::new(&package).join(&entry.source_path);
            let file = std::fs::File::open(&file_path)
                .map_err(|e| error_exit("io", format!("打开 {} 失败：{e}", file_path.display())))?;
            let input_size = file
                .metadata()
                .map_err(|e| error_exit("io", e))?
                .len();
            emit("log", serde_json::json!({
                "message": format!("写入 {} → LUN {} 起始扇区 {}（{} 扇区）", entry.filename, entry.lun, sectors, entry.sector_count),
            }));
            // 进入分区：大进度条定位到 k/N，小进度条从 0 开始
            if let Ok(mut label) = current_label.lock() {
                *label = entry.label.clone();
            }
            emit_total_progress(done_parts.load(Ordering::Relaxed), total_parts, 0.0, &entry.label);
            let mut file = file;
            fh.program(&mut file, input_size, sectors, entry.sector_count, entry.lun, sector_size, &entry.label, &entry.filename)
                .map_err(|e| error_exit("program", e))?;
            let done = done_parts.fetch_add(1, Ordering::Relaxed) + 1;
            emit_total_progress(done, total_parts, 0.0, "");
        }
        // 5.5) A/B 通刷补写：同一份镜像写到另一个槽位（GPT 的 first_lba / 扇区数）。
        for job in &ab_jobs {
            let file_path = Path::new(&package).join(&job.source_path);
            let mut file = std::fs::File::open(&file_path)
                .map_err(|e| error_exit("io", format!("打开 {} 失败：{e}", file_path.display())))?;
            let input_size = file.metadata().map_err(|e| error_exit("io", e))?.len();
            emit("log", serde_json::json!({
                "message": format!(
                    "A/B 通刷：{} → {}（LUN {} 起始扇区 {}，{} 扇区）",
                    job.filename, job.label, job.lun, job.start_sector, job.sector_count
                ),
            }));
            if let Ok(mut label) = current_label.lock() {
                *label = job.label.clone();
            }
            emit_total_progress(done_parts.load(Ordering::Relaxed), total_parts, 0.0, &job.label);
            fh.program(&mut file, input_size, job.start_sector, job.sector_count, job.lun, sector_size, &job.label, &job.filename)
                .map_err(|e| error_exit("program", e))?;
            let done = done_parts.fetch_add(1, Ordering::Relaxed) + 1;
            emit_total_progress(done, total_parts, 0.0, "");
        }
        // 分区全部写完 → 总进度打满（UI 的大进度条据此收尾）
        emit_total_progress(total_parts, total_parts, 1.0, "");

        // 6) 可选：执行 erase-only 条目
        for entry in &plan.erase_only_entries {
            if !erase {
                emit("log", serde_json::json!({
                    "message": format!("跳过 erase-only 条目（LUN {} 扇区 {}..{}），加 --erase 才执行", entry.lun, entry.start_sector, entry.start_sector + entry.sector_count),
                }));
                continue;
            }
            let capacity = lun_sector_counts.get(&entry.lun).copied().flatten();
            let sectors = resolve_entry_sector(&entry.start_sector_expression, capacity, entry.start_sector)
                .map_err(|e| error_exit("sector_expression", format!("erase 条目：{e}")))?;
            fh.erase(sectors, entry.sector_count, entry.lun, sector_size, "", "")
                .map_err(|e| error_exit("erase", e))?;
        }

        // 7) 应用 patch*.xml + 设置启动盘（C++ 版收尾流程，缺这步会卡开机）
        apply_patches_and_set_bootable(&mut fh, &package, &lun_sector_counts, storage_arg(args))?;

        // 8) 自动重启（--reboot，对应界面上的「自动重启」勾选）。
        // 注意：重启失败不影响「刷写成功」这个结论 —— 数据已经落盘了。
        let mut rebooted = false;
        let reboot_note;
        if has_flag(args, "reboot") {
            match fh.reboot(false) {
                Ok(acked) => {
                    rebooted = true;
                    reboot_note = if acked { "已重启到系统".to_string() } else { "已提交重启（未收到 ACK）".to_string() };
                }
                Err(e) => reboot_note = format!("刷写已完成，但自动重启失败（{e}）—— 请手动重启设备"),
            }
            emit("log", serde_json::json!({ "message": reboot_note }));
        }

        emit("result", serde_json::json!({
            "flashed": true,
            "entries": entries.len(),
            "skippedKeepData": skipped_by_keep,
            "rebooted": rebooted,
        }));
        Ok(0)
    };
    match run() {
        Ok(code) => code,
        Err(code) => code,
    }
}

/// 解析并应用 patch*.xml 里的 DISK patch，然后设置可启动存储盘。
/// 对齐 C++ EdlWorker：patchN.xml 的 N 是 LUN 号；含 NUM_DISK_SECTORS 的动态表达式
/// 需要对应 LUN 容量，容量未知则跳过（fail-closed，不把 0 当容量）。
///
/// `value="CRC32(start,num_bytes)"` 是**设备侧当前内容的 CRC-32**，必须按 XML 顺序
/// 逐条回读设备求值 —— 真实包的 patch0.xml 就是「先改 GPT 头字段、再算头 CRC、
/// 先清零 CRC 字段、再算 92 字节头 CRC」。历史实现把它当未知表达式整条跳过，
/// 导致 GPT 头 CRC 补不上，只能靠 loader 的 fixgpt 兜底。
fn apply_patches_and_set_bootable(
    fh: &mut FirehoseClient<'_, SerialPortTransport>,
    package: &str,
    lun_sector_counts: &std::collections::BTreeMap<u32, Option<u64>>,
    storage: kun_core::StorageType,
) -> Result<(), i32> {
    let mut patch_files: Vec<std::path::PathBuf> = std::fs::read_dir(package)
        .map_err(|e| error_exit("io", format!("读取固件目录失败：{e}")))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_file())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(|n| {
                    n.to_ascii_lowercase().starts_with("patch")
                        && n.to_ascii_lowercase().ends_with(".xml")
                })
                .unwrap_or(false)
        })
        .collect();
    patch_files.sort();
    let capacity_of = |lun: u32| lun_sector_counts.get(&lun).copied().flatten();

    let mut applied = 0usize;
    let mut skipped: Vec<String> = Vec::new();
    for path in &patch_files {
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("patch.xml")
            .to_string();
        let content = std::fs::read(path)
            .map_err(|e| error_exit("io", format!("读取 {:?} 失败：{e}", path)))?;
        let elements = scan_start_elements(&content)
            .map_err(|e| error_exit("patch", format!("解析 {:?} 失败：{e}", path)))?;
        // 表达式求值 / 跳过判定全在 kun-storage::patch 里（可单测），这里只负责
        // 「按 XML 顺序逐条下发 + 遇 CRC32 先回读设备」。
        let (ops, file_skipped) = kun_storage::patch::plan_patch_ops(&elements, capacity_of);
        skipped.extend(file_skipped.into_iter().map(|reason| format!("{file_name}：{reason}")));
        if ops.is_empty() {
            continue;
        }
        let mut file_applied = 0usize;
        for op in &ops {
            let value = match &op.value {
                kun_storage::patch::PatchOpValue::Literal(text) => text.clone(),
                kun_storage::patch::PatchOpValue::Crc32 {
                    start_sector,
                    num_bytes,
                } => {
                    let Some(sectors) = sectors_for_bytes(*num_bytes, op.sector_size) else {
                        skipped.push(format!(
                            "{file_name}：CRC32 长度 {num_bytes} 与扇区大小 {} 不兼容",
                            op.sector_size
                        ));
                        continue;
                    };
                    // 按 XML 顺序回读**设备此刻**的内容：前面的 patch 已经落盘，
                    // 所以这里算出的 CRC 才是最终该写进 GPT 头的那个值。
                    let bytes = fh
                        .read_to_byte_array(*start_sector, sectors, op.lun, op.sector_size, "", "")
                        .map_err(|e| {
                            error_exit(
                                "patch",
                                format!(
                                    "回读设备计算 CRC32 失败（LUN {} 扇区 {}，{} 字节）：{e}",
                                    op.lun, start_sector, num_bytes
                                ),
                            )
                        })?;
                    let take = (*num_bytes as usize).min(bytes.len());
                    if take < *num_bytes as usize {
                        return Err(error_exit(
                            "patch",
                            format!(
                                "回读字节不足：需要 {num_bytes} 字节，只拿到 {}（LUN {}）",
                                bytes.len(),
                                op.lun
                            ),
                        ));
                    }
                    kun_core::crc32::crc32(&bytes[..take]).to_string()
                }
            };
            fh.patch(
                op.sector_size,
                op.byte_offset,
                op.lun,
                op.size_in_bytes,
                &op.start_sector.to_string(),
                &value,
            )
            .map_err(|e| {
                error_exit(
                    "patch",
                    format!(
                        "{file_name}：LUN {} 起始扇区 {} 应用失败：{e}",
                        op.lun, op.start_sector
                    ),
                )
            })?;
            applied += 1;
            file_applied += 1;
        }
        if file_applied > 0 {
            emit(
                "log",
                serde_json::json!({"message": format!("应用分区表修正 {file_name}：{file_applied} 项")}),
            );
        }
    }
    // 用户视角的收尾结论：这是刷写流程「最后一步补分区表信息」，
    // 说清楚「应用了 N 项、跳过 N 项」即可，不暴露 GPT Patch / CRC32 这些内部名词。
    emit("log", serde_json::json!({
        "message": format!(
            "应用分区表修正：共 {applied} 项，跳过 {} 项",
            skipped.len()
        ),
    }));
    // 跳过原因逐条列出：以前只报一个总数，用户无从判断「是不是把分区表写坏了」。
    for reason in &skipped {
        emit("log", serde_json::json!({"message": format!("  跳过 {reason}")}));
    }

    // GPT 主备同步 + CRC 修复（C++ 同款 fixgpt）：主机侧 CRC32 patch 已按设备内容
    // 算出真值，但仍有 loader 依赖 fixgpt 重算主备；能修就修，修不了不判失败。
    if applied > 0 {
        emit("log", serde_json::json!({"message": "校准分区表…"}));
        match fh.fix_gpt(None, None) {
            Ok(true) => emit(
                "log",
                serde_json::json!({"message": "分区表校准完成"}),
            ),
            Ok(false) => emit("log", serde_json::json!({
                "message": "分区表校准跳过：本设备不支持（分区数据已写入）"
            })),
            Err(err) => emit(
                "log",
                serde_json::json!({"message": format!("分区表校准失败：{err}")}),
            ),
        }
    }

    // 设置可启动存储盘（UFS=1, eMMC=0）——不做这步设备可能找不到启动分区。
    let boot_value = if matches!(storage, kun_core::StorageType::Ufs) { 1u32 } else { 0u32 };
    fh.set_bootable_storage_drive(boot_value)
        .map_err(|e| error_exit("bootable", format!("设置启动盘失败：{e}")))?;
    // 不写 `value=1`：用户不知道 0/1 是什么，直接说存储类型。
    let storage_name = if matches!(storage, kun_core::StorageType::Ufs) { "UFS" } else { "eMMC" };
    emit("log", serde_json::json!({"message": format!("已指定启动盘：{storage_name}")}));
    Ok(())
}

fn edl_reboot(args: &[String]) -> i32 {
    let Some(port) = opt_string(args, "port") else {
        return error_exit("invalid_input", "缺少 --port");
    };
    let to_edl = has_flag(args, "edl");
    let run = || -> Result<i32, i32> {
        let mut conn = connect(&port)?;
        let _ = ensure_firehose(&mut conn, args)?;
        let mut fh = firehose_for(&mut conn);
        match fh.reboot(to_edl) {
            Ok(true) => emit("result", serde_json::json!({ "rebooted": true, "acknowledged": true })),
            Ok(false) => emit("result", serde_json::json!({ "rebooted": true, "acknowledged": false, "note": "设备未按时返回 ACK，按已提交处理" })),
            Err(err) => return Err(error_exit("reboot", err)),
        }
        Ok(0)
    };
    match run() {
        Ok(code) => code,
        Err(code) => code,
    }
}

// ═══════════════════════════════════════════════════════════════════════════
//  维护类子命令（C++ EDL 页「高级功能 ▾」的对应实现）
//
//  统一口径：
//    · 危险命令一律要求显式 --yes，缺了就 64 退出并说清后果；
//    · 只读命令不发任何写 XML，读不到就 fail-closed 报错，不猜容量/不改字节；
//    · 所有动作都往 stdout 吐 NDJSON 事件，UI 按事件实时写操作日志。
// ═══════════════════════════════════════════════════════════════════════════

/// 建立连接 + 引导 + configure，返回 (连接, 有效扇区大小, LUN0 容量)。
///
/// 有效扇区大小与 C++ `sectorSize()` 同口径：`--sector-size` 显式给了就用，
/// 否则 UFS 4096 / eMMC 512（由 `--storage` 决定）。
fn open_edl(
    port: &str,
    args: &[String],
) -> Result<(Conn, u32, Option<u64>), i32> {
    let mut conn = connect(port)?;
    let config = ensure_firehose(&mut conn, args)?;
    let sector_size = opt::<u32>(args, "sector-size")
        .filter(|&s| s >= 512)
        .unwrap_or(if matches!(storage_arg(args), kun_core::StorageType::Emmc) { 512 } else { 4096 });
    Ok((conn, sector_size, config.lun0_storage_bytes))
}

/// LUN 数：UFS 通常 6 个，eMMC 只有 LUN0（与 C++ `readStorageInfo` 同口径）。
fn lun_count(args: &[String]) -> u32 {
    if matches!(storage_arg(args), kun_core::StorageType::Emmc) { 1 } else { 6 }
}

fn require_yes(args: &[String], action: &str, consequence: &str) -> Option<i32> {
    if has_flag(args, "yes") {
        return None;
    }
    emit("error", serde_json::json!({
        "kind": "confirm",
        "message": format!("{action}会真实改写设备数据：{consequence}。确认无误后加 --yes 再执行"),
    }));
    Some(64)
}

// ─────────────────────────────────────────────────────────────────────────────
//  小米 FDL 进 EDL（移植 C++ XiaomiEdlPage 的流程）：
//  fastboot devices → getvar unlocked → getvar token（读 blob）→（用户签名）→
//  stage <仅 sig 的临时文件> → oem edl → 等 9008 重枚举。
// ─────────────────────────────────────────────────────────────────────────────

/// fastboot `getvar` 回包形如 `(bootloader) token: xxxx`，取冒号后的值。
fn fdl_grep_var(output: &str, key: &str) -> String {
    let needle = format!("{key}:");
    for line in output.lines() {
        let line = line.trim();
        if let Some(i) = line.find(&needle) {
            return line[i + needle.len()..].trim().to_string();
        }
    }
    String::new()
}

/// 从读 blob 的回包里抠出 blob 本体（token → blob → 最长一段 hex → 原文）。
fn fdl_extract_blob(output: &str) -> String {
    let mut value = fdl_grep_var(output, "token");
    if value.is_empty() {
        value = fdl_grep_var(output, "blob");
    }
    if !value.is_empty() {
        return value;
    }
    let mut best = String::new();
    for line in output.lines() {
        let line = line.trim();
        if line.starts_with('<') {
            continue;
        }
        let hex: String = line
            .rsplit_once(':')
            .map(|(_, v)| v)
            .unwrap_or(line)
            .chars()
            .filter(|c| !c.is_whitespace() && *c != ':' && *c != '-')
            .collect();
        let hex = hex.strip_prefix("0x").unwrap_or(&hex);
        if hex.len() >= 32 && hex.len() > best.len() && hex.chars().all(|c| c.is_ascii_hexdigit()) {
            best = hex.to_string();
        }
    }
    if best.len() >= 32 {
        best
    } else {
        output.trim().to_string()
    }
}

/// sig 支持十六进制（空格/冒号/连字符/0x）或 Base64 两种写法；都不认识返回 None。
fn fdl_parse_bytes(text: &str) -> Option<Vec<u8>> {
    let cleaned: String = text
        .chars()
        .filter(|c| !c.is_whitespace() && *c != ':' && *c != '-')
        .collect();
    let hex_text = cleaned.strip_prefix("0x").unwrap_or(&cleaned);
    if !hex_text.is_empty()
        && hex_text.len() % 2 == 0
        && hex_text.chars().all(|c| c.is_ascii_hexdigit())
    {
        return hex::decode(hex_text).ok().filter(|v| !v.is_empty());
    }
    use base64::Engine;
    base64::engine::general_purpose::STANDARD
        .decode(text.trim())
        .ok()
        .filter(|v| !v.is_empty())
}

/// 等 9008 端口出现（以设备枚举为唯一判据：`oem edl` 的退出码不可靠）。
fn fdl_wait_9008(timeout_ms: u64) -> Option<String> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    loop {
        if let Ok(ports) = serialport::available_ports() {
            for port in ports {
                let text = format!("{:?}", port.port_type);
                if text.contains("9008") || port.port_name.to_ascii_lowercase().contains("9008") {
                    return Some(port.port_name);
                }
            }
        }
        if std::time::Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
}

/// `edl fdl-mi`：小米 FDL 进 EDL 全流程。
/// `--phase token`（默认）只读地取 blob / BL 状态；`--phase enter --sig <hex|base64>` 上传签名并切 EDL。
fn edl_fdl_mi(args: &[String]) -> i32 {
    use kun_app::external_tools::{run_timeout, ToolsPaths};
    use std::time::Duration;

    let phase = opt_string(args, "phase").unwrap_or_else(|| "token".to_string());
    let paths = ToolsPaths::detect();

    // 列设备也不能无超时（无设备时 fastboot devices 可能挂住）。
    emit("log", serde_json::json!({ "message": "$ fastboot devices" }));
    let devices = match run_timeout(&paths.fastboot, &["devices"], Duration::from_secs(10)) {
        Ok(out) => out,
        Err(e) => return error_exit("fastboot", format!("fastboot 不可用：{e}")),
    };
    let serial = devices
        .stdout
        .lines()
        .map(str::trim)
        .find(|l| l.ends_with("fastboot"))
        .and_then(|l| l.split_whitespace().next())
        .unwrap_or("")
        .to_string();
    if serial.is_empty() {
        return error_exit("fastboot", "未检测到 Fastboot 设备：请先让手机进入 Fastboot 模式");
    }
    emit("log", serde_json::json!({ "message": format!("Fastboot 端口：{serial}") }));

    // 后续命令统一带 `-s <serial>`：多设备并接时不能落到别的设备上；且全部带超时。
    let fb = |argv: &[&str]| -> Result<kun_app::external_tools::ToolOutput, String> {
        let mut full: Vec<&str> = vec!["-s", serial.as_str()];
        full.extend_from_slice(argv);
        emit("log", serde_json::json!({ "message": format!("$ fastboot {}", full.join(" ")) }));
        run_timeout(&paths.fastboot, &full, Duration::from_secs(60))
    };

    // ② BL 已解锁 → 不需要签名，直接进 EDL。
    let unlocked = match fb(&["getvar", "unlocked"]) {
        Ok(out) => fdl_grep_var(&format!("{}{}", out.stdout, out.stderr), "unlocked"),
        Err(_) => String::new(),
    }
    .eq_ignore_ascii_case("yes");

    if phase == "token" {
        let blob = if unlocked {
            String::new()
        } else {
            match fb(&["getvar", "token"]) {
                Ok(out) => fdl_extract_blob(&format!("{}{}", out.stdout, out.stderr)),
                Err(e) => return error_exit("fastboot", format!("读取 token 失败：{e}")),
            }
        };
        if !unlocked && blob.is_empty() {
            return error_exit("fastboot", "没有读到 blob：设备可能不在 Fastboot 或机型不支持 getvar token");
        }
        emit("fdlToken", serde_json::json!({
            "serial": serial, "unlocked": unlocked, "blob": blob
        }));
        emit("result", serde_json::json!({ "phase": "token", "unlocked": unlocked }));
        return 0;
    }

    if phase != "enter" {
        return error_exit("invalid_input", format!("未知 phase {phase}（可选 token / enter）"));
    }

    // ⚠️ enter 阶段是破坏性操作：必须显式 --yes。
    if !has_flag(args, "yes") {
        emit("error", serde_json::json!({
            "kind": "confirm",
            "message": "上传签名并切换到 9008 会真实改写设备状态：确认无误后加 --yes 再执行"
        }));
        return 64;
    }

    if !unlocked {
        let Some(sig_text) = opt_string(args, "sig") else {
            return error_exit("invalid_input", "BL 未解锁，必须提供 --sig <十六进制|Base64>");
        };
        let Some(bytes) = fdl_parse_bytes(&sig_text) else {
            return error_exit("invalid_input", "sig 格式不认识（支持十六进制与 Base64）");
        };
        let dir = std::env::temp_dir().join("KunClient");
        if let Err(e) = std::fs::create_dir_all(&dir) {
            return error_exit("io", format!("创建临时目录失败：{e}"));
        }
        let sign_path = dir.join("sign.bin");
        if let Err(e) = std::fs::write(&sign_path, &bytes) {
            return error_exit("io", format!("写临时签名文件失败：{e}"));
        }
        emit("log", serde_json::json!({
            "message": format!("临时签名文件已写入（{} 字节 = 仅 sig，不含 blob）", bytes.len())
        }));
        let staged = fb(&["stage", &sign_path.to_string_lossy()]);
        let _ = std::fs::remove_file(&sign_path);
        match staged {
            Ok(out) if out.ok => emit("log", serde_json::json!({ "message": "签名已送进设备暂存区" })),
            Ok(out) => return error_exit("fastboot", format!("签名上传失败：{}", out.combined())),
            Err(e) => return error_exit("fastboot", format!("签名上传失败：{e}")),
        }
    } else {
        emit("log", serde_json::json!({ "message": "BL 已解锁，跳过签名上传" }));
    }

    // oem edl 之后设备当场断 USB，退出码不可靠；以 9008 枚举为唯一判据。
    let _ = fb(&["oem", "edl"]);
    emit("log", serde_json::json!({ "message": "已下发 oem edl，等待 9008 端口出现…" }));
    match fdl_wait_9008(30_000) {
        Some(port) => {
            emit("result", serde_json::json!({ "phase": "enter", "enteredEdl": true, "port": port }));
            0
        }
        None => {
            emit("result", serde_json::json!({
                "phase": "enter", "enteredEdl": false,
                "note": "30 秒内没有出现 9008 端口；检查 sig 是否配套 / 机型是否封锁 oem edl / 驱动是否安装"
            }));
            2
        }
    }
}

/// `edl reboot-to`：经 EDL 写 misc 的 BCB 后重启到指定模式（高通功能菜单的 EDL 通道）。
/// 与快捷操作的 adb/fastboot 互补：设备只在 9008 时也能重启到系统 / Recovery / FastbootD。
fn edl_reboot_to(args: &[String]) -> i32 {
    let Some(port) = opt_string(args, "port") else {
        return error_exit("invalid_input", "缺少 --port");
    };
    let Some(target) = opt_string(args, "target") else {
        return error_exit("invalid_input", "缺少 --target <system|recovery|fastbootd>");
    };
    if let Some(code) = require_yes(args, "EDL 重启到指定模式", "会改写 misc 的启动命令并重启设备") {
        return code;
    }
    let command: Option<&str> = match target.as_str() {
        "system" => None, // 清空残留 BCB，正常启动
        "recovery" => Some("boot-recovery"),
        "fastbootd" => Some("boot-fastboot"),
        other => return error_exit("invalid_input", format!("未知目标 {other}（可选 system / recovery / fastbootd）")),
    };
    let run = || -> Result<i32, i32> {
        let (mut conn, sector_size, _) = open_edl(&port, args)?;
        let mut fh = firehose_for(&mut conn);
        resume_vip_if_requested(&mut fh, args)?;
        // misc 可能在任意 LUN，不跟 UI 当前选的 LUN 走。
        let misc = match find_partition_across_luns(&mut fh, 0..lun_count(args), sector_size, "misc") {
            Ok(p) => p,
            Err(e) => return Err(error_exit("gpt", e)),
        };
        let mut block = fh
            .read_to_byte_array(misc.first_lba, 1, misc.lun, sector_size, "misc", "misc.bin")
            .map_err(|e| error_exit("read", format!("读取 misc 失败：{e}")))?;
        let payload: Vec<u8> = match command {
            Some(c) => kun_storage::maintenance::build_bcb_payload(c)
                .ok_or_else(|| error_exit("invalid_input", "BCB 命令非法（超长或含 NUL）"))?,
            None => vec![0u8; kun_storage::maintenance::BCB_COMMAND_BYTES],
        };
        if payload.len() > block.len() {
            return Err(error_exit("gpt", "BCB 载荷超过 misc 首扇区容量"));
        }
        block[..payload.len()].copy_from_slice(&payload);
        let size = block.len() as u64;
        let mut cursor = std::io::Cursor::new(block);
        fh.program(
            &mut cursor,
            size,
            misc.first_lba,
            1,
            misc.lun,
            sector_size,
            "misc",
            "misc.bin",
        )
        .map_err(|e| error_exit("program", format!("写回 misc 失败：{e}")))?;
        let verify = fh
            .read_to_byte_array(misc.first_lba, 1, misc.lun, sector_size, "misc", "misc.bin")
            .map_err(|e| error_exit("read", format!("回读 misc 失败：{e}")))?;
        let after = kun_storage::maintenance::read_bcb_command(&verify);
        let expected = command.unwrap_or("");
        if after != expected {
            return Err(error_exit(
                "verify",
                format!("BCB 回读不符：期望「{expected}」，实际「{after}」——请勿重启"),
            ));
        }
        emit("log", serde_json::json!({
            "message": format!("misc BCB 已写入「{}」（LUN {}），回读确认",
                if expected.is_empty() { "（空，正常启动）" } else { expected }, misc.lun)
        }));
        match fh.reboot(false) {
            Ok(acked) => emit("result", serde_json::json!({
                "target": target, "bcb": expected, "rebootAck": acked
            })),
            Err(e) => emit("result", serde_json::json!({
                "target": target, "bcb": expected, "rebootAck": false,
                "note": format!("BCB 已写入，但重启命令失败：{e}")
            })),
        }
        Ok(0)
    };
    run().unwrap_or_else(|code| code)
}

/// `edl storage-info`：逐 LUN 查询容量与存储型号（只发 getstorageinfo，不写任何扇区）。
fn edl_storage_info(args: &[String]) -> i32 {
    let Some(port) = opt_string(args, "port") else {
        return error_exit("invalid_input", "缺少 --port");
    };
    let run = || -> Result<i32, i32> {
        let (mut conn, sector_size, lun0) = open_edl(&port, args)?;
        let mut fh = firehose_for(&mut conn);
        resume_vip_if_requested(&mut fh, args)?;
        let count = lun_count(args);
        let mut luns = Vec::new();
        let mut lun0_bytes = None;
        for lun in 0..count {
            emit("progress", serde_json::json!({ "done": lun, "total": count }));
            let bytes = if lun == 0 { lun0 } else { None }
                .or_else(|| fh.get_storage_info(lun).ok().filter(|&b| b > 0));
            if lun == 0 {
                lun0_bytes = bytes;
            }
            emit("log", serde_json::json!({
                "message": match bytes {
                    Some(b) => format!("LUN {lun}：{}（{} 字节）", human_bytes(b), b),
                    None => format!("LUN {lun}：容量未知（loader 未返回，不猜）"),
                }
            }));
            luns.push(serde_json::json!({
                "lun": lun,
                "bytes": bytes,
                "human": bytes.map(human_bytes),
            }));
        }
        emit("result", serde_json::json!({
            "storageType": fh.detected_storage_type(),
            "storageVendor": fh.detected_storage_vendor(),
            "storageProduct": fh.detected_storage_product(),
            "chipSerial": fh.detected_chip_serial(),
            "lun0Bytes": lun0_bytes,
            "sectorSize": sector_size,
            "luns": luns,
        }));
        Ok(0)
    };
    run().unwrap_or_else(|code| code)
}

/// `edl chip-info`：只发 NOP 读存储芯片（厂商 / 类型 / 序列号 / 芯片型号）。
fn edl_chip_info(args: &[String]) -> i32 {
    let Some(port) = opt_string(args, "port") else {
        return error_exit("invalid_input", "缺少 --port");
    };
    let run = || -> Result<i32, i32> {
        let (mut conn, sector_size, lun0) = open_edl(&port, args)?;
        let mut fh = firehose_for(&mut conn);
        resume_vip_if_requested(&mut fh, args)?;
        // NOP 之外的线索都来自 configure / getstorageinfo 的返回报文。
        let _ = fh.ping(5_000);
        if lun0.is_none() {
            let _ = fh.get_storage_info(0);
        }
        let mut info = kun_core::DeviceInfo::default();
        fh.enrich_device_info(&mut info);
        // 字库牌子（MiUfsProbe 同口径）：解析整包 loader 回文（`storage_brand`）——
        // storage_type 小写、vendor 只 Trim、rawLine（没有 INFO 行时 = 压缩后的回包）。
        // 逐行的 `detected_storage_vendor`（大写口径）只当兜底。
        let brand = kun_edl::storage_brand::parse_storage_brand(&fh.observed_text());
        let vendor = brand.vendor.clone().unwrap_or_else(|| info.storage_vendor.clone());
        let storage_type = if brand.storage_type.is_empty() {
            info.storage.clone()
        } else {
            brand.storage_type.clone()
        };
        let chip_serial = brand.chip_serial.clone().unwrap_or_else(|| info.serial.clone());
        let brand_title = kun_edl::storage_brand::storage_brand_title(&brand);
        // F4：--resume 跳过 Sahara，brand/model/msmId/saharaVersion 这些只存在于
        // Sahara 握手报文里的字段拿不到。明确标注来源，别让 UI 把空串当"未知设备"。
        let resumed = has_flag(args, "resume");
        emit("result", serde_json::json!({
            "vendor": vendor,
            "type": storage_type,
            "product": info.storage_product,
            "chipSerial": chip_serial,
            "rawLine": brand.raw_line,
            "brandTitle": brand_title,
            "model": info.model,
            "brand": info.brand,
            "msmId": info.msm_id,
            "saharaVersion": info.sahara_version,
            "lun0Bytes": lun0,
            "sectorSize": sector_size,
            "identityComplete": !resumed,
            "note": if resumed {
                "当前为 --resume 会话（设备已在 Firehose）：Sahara 身份字段 brand/model/msmId/saharaVersion 不可用；重新进 EDL 后不加 --resume 可获取完整身份"
            } else {
                ""
            },
        }));
        emit("log", serde_json::json!({
            "message": format!(
                "字库：{} {} {}（序列号 {}）",
                if vendor.is_empty() { "厂商未知" } else { &vendor },
                if storage_type.is_empty() { "" } else { &storage_type },
                if info.storage_product.is_empty() { "" } else { &info.storage_product },
                if chip_serial.is_empty() { "未返回" } else { &chip_serial },
            )
        }));
        if !brand.raw_line.is_empty() {
            emit("log", serde_json::json!({ "message": format!("字库回包原文：{}", brand.raw_line) }));
        }
        Ok(0)
    };
    run().unwrap_or_else(|code| code)
}

/// 读 GPT 并解析成 `Vec<PartitionInfo>`（`edl_read_gpt` 与各类维护命令共用）。
fn fetch_partitions(
    fh: &mut FirehoseClient<'_, SerialPortTransport>,
    lun: u32,
    sector_size: u32,
) -> Result<Vec<kun_core::PartitionInfo>, String> {
    let data = fh
        .read_to_byte_array(0, kun_storage::gpt::primary_gpt_sector_count(sector_size), lun, sector_size, "", "")
        .map_err(|e| e.to_string())?;
    kun_storage::gpt::parse_gpt(&data, sector_size, lun).map_err(|e| e.to_string())
}

/// 按名字在已解析的分区表里找行（大小写不敏感 + A/B 槽位归一）。
fn find_partition<'a>(
    partitions: &'a [kun_core::PartitionInfo],
    name: &str,
) -> Option<&'a kun_core::PartitionInfo> {
    let wanted = kun_storage::maintenance::normalize_partition_name(name);
    partitions
        .iter()
        .find(|p| kun_storage::maintenance::normalize_partition_name(&p.name) == wanted)
}

/// `--lun` 显式给了就只扫那一张表，否则按存储类型扫全部 LUN。
/// F2/F3：devinfo/modem/modemst 这类分区常在 LUN4/LUN5，固定 LUN0 会误报"没有该分区"。
fn target_luns(args: &[String]) -> Vec<u32> {
    match opt::<u32>(args, "lun") {
        Some(lun) => vec![lun],
        None => (0..lun_count(args)).collect(),
    }
}

/// 跨 LUN 按预设名单找分区（大小写不敏感 + A/B 槽位归一），按原始名去重。
/// 返回 (命中的分区, 名单里没找到的名字)。
fn find_partitions_across_luns(
    fh: &mut FirehoseClient<'_, SerialPortTransport>,
    luns: impl IntoIterator<Item = u32>,
    sector_size: u32,
    preset: &[&str],
) -> Result<(Vec<kun_core::PartitionInfo>, Vec<String>), String> {
    let mut matched: Vec<kun_core::PartitionInfo> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for lun in luns {
        let partitions = fetch_partitions(fh, lun, sector_size)?;
        let selection = kun_storage::maintenance::match_partition_preset(
            partitions.iter().map(|p| p.name.as_str()),
            preset,
        );
        for name in selection.matched {
            if seen.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
                continue;
            }
            if let Some(part) = partitions.iter().find(|p| p.name == name) {
                seen.push(part.name.clone());
                matched.push(part.clone());
            }
        }
    }
    let missing = kun_storage::maintenance::match_partition_preset(
        seen.iter().map(String::as_str),
        preset,
    )
    .missing;
    Ok((matched, missing))
}

/// 跨 LUN 找单个分区，返回的 PartitionInfo 带它真实所在的 lun。
fn find_partition_across_luns(
    fh: &mut FirehoseClient<'_, SerialPortTransport>,
    luns: impl IntoIterator<Item = u32>,
    sector_size: u32,
    name: &str,
) -> Result<kun_core::PartitionInfo, String> {
    let (found, _) = find_partitions_across_luns(fh, luns, sector_size, &[name])?;
    found
        .into_iter()
        .next()
        .ok_or_else(|| format!("分区表里没有 {name}（已扫描全部指定 LUN）"))
}

/// 把 RAW 回读流直接写到磁盘：临时 `.part` → 完整落盘 → 原子替换目标文件。
///
/// 不按分区大小预分配内存，也没有 MiB/GiB 上限；内存里始终只有一块 1 MiB 协议缓冲。
/// 读失败、磁盘满、取消或写文件失败时删除临时文件，不会留下半截备份冒充成功。
fn read_to_partition_file<T: kun_edl::transport::Transport>(
    fh: &mut FirehoseClient<'_, T>,
    start_sector: u64,
    sector_count: u64,
    lun: u32,
    sector_size: u32,
    label: &str,
    filename: &str,
    path: &Path,
) -> Result<u64, String> {
    let base = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("partition.bin");
    let tmp = path.with_file_name(format!(".{base}.{}.part", std::process::id()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&tmp)
        .map_err(|e| format!("创建临时回读文件 {} 失败：{e}", tmp.display()))?;
    let bytes = match fh.read_to_writer(
        &mut file,
        start_sector,
        sector_count,
        lun,
        sector_size,
        label,
        filename,
    ) {
        Ok(bytes) => bytes,
        Err(e) => {
            drop(file);
            let _ = std::fs::remove_file(&tmp);
            return Err(e.to_string());
        }
    };
    if let Err(e) = file.flush().and_then(|_| file.sync_all()) {
        drop(file);
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("写入回读文件 {} 失败：{e}", path.display()));
    }
    drop(file);
    // Windows 的 rename 不覆盖已有文件；新文件已完整落盘后才替换旧目标。
    if path.exists() {
        if let Err(e) = std::fs::remove_file(path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("替换已有文件 {} 失败：{e}", path.display()));
        }
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("保存回读文件 {} 失败：{e}", path.display()));
    }
    Ok(bytes)
}

/// 分块判断文件是否全是 0x00 / 0xFF（不把大备份整份读进内存）。
fn file_looks_blank(path: &Path) -> bool {
    use std::io::Read as _;
    let Ok(mut file) = std::fs::File::open(path) else { return false };
    let mut block = [0u8; 1024 * 1024];
    loop {
        let Ok(n) = file.read(&mut block) else { return false };
        if n == 0 {
            return true;
        }
        if block[..n].iter().any(|&b| b != 0x00 && b != 0xFF) {
            return false;
        }
    }
}

/// `edl read`：把选定分区回读成镜像文件（只读，大小不设限，流式落盘）。
///
/// `--partition <名字>` 可重复；`--lun N` 指定在哪张分区表里找（不给则跨全部 LUN 找）。
fn edl_read_partition(args: &[String]) -> i32 {
    let Some(port) = opt_string(args, "port") else {
        return error_exit("invalid_input", "缺少 --port");
    };
    let Some(out_dir) = opt_string(args, "out") else {
        return error_exit("invalid_input", "缺少 --out <输出目录>");
    };
    let mut names: Vec<String> = Vec::new();
    let mut index = 0usize;
    while index < args.len() {
        if args[index] == "--partition" {
            if let Some(name) = args.get(index + 1) {
                names.push(name.clone());
            }
            index += 2;
        } else {
            index += 1;
        }
    }
    if names.is_empty() {
        return error_exit("invalid_input", "至少给一个 --partition <分区名>");
    }
    // 显式给了 --lun 就只扫那一张表；否则按存储类型扫全部 LUN ——
    // boot / modem / super 等分区分属不同 LUN，固定 LUN0 会把它们全判成「分区表里没有」。
    let luns: Vec<u32> = match opt_parsed::<u32>(args, "lun") {
        Ok(Some(lun)) => vec![lun],
        Ok(None) => (0..lun_count(args)).collect(),
        Err(e) => return error_exit("invalid_input", e),
    };

    let run = || -> Result<i32, i32> {
        let (mut conn, sector_size, _) = open_edl(&port, args)?;
        if let Err(e) = std::fs::create_dir_all(&out_dir) {
            return Err(error_exit("io", format!("创建输出目录 {out_dir} 失败：{e}")));
        }
        let mut written = Vec::new();
        {
            let mut fh = firehose_for(&mut conn);
            resume_vip_if_requested(&mut fh, args)?;
            // 逐 LUN 读 GPT；某个 LUN 没有分区表/读不到不影响其余 LUN。
            let mut tables: Vec<Vec<kun_core::PartitionInfo>> = Vec::new();
            let mut last_error = String::new();
            for &lun in &luns {
                match fetch_partitions(&mut fh, lun, sector_size) {
                    Ok(partitions) if !partitions.is_empty() => tables.push(partitions),
                    Ok(_) => {}
                    Err(e) => last_error = e.to_string(),
                }
            }
            if tables.is_empty() {
                return Err(error_exit("gpt", format!("读取 GPT 失败：{last_error}")));
            }
            let total: usize = tables.iter().map(Vec::len).sum();
            emit("log", serde_json::json!({
                "message": format!("已读取 {} 个 LUN 的分区表，共 {} 个分区", tables.len(), total),
            }));
            for name in &names {
                let Some(partition) = tables
                    .iter()
                    .flat_map(|parts| parts.iter())
                    .find(|p| find_partition(std::slice::from_ref(*p), name).is_some())
                    .cloned()
                else {
                    emit("log", serde_json::json!({ "message": format!("跳过 {name}：分区表里没有这个分区") }));
                    continue;
                };
                let sectors = partition.sector_count();
                if sectors == 0 {
                    emit("log", serde_json::json!({ "message": format!("跳过 {name}：扇区范围无效") }));
                    continue;
                }
                emit("log", serde_json::json!({
                    "message": format!("回读 {}：LUN {} 起始扇区 {} 共 {} 扇区（{}）",
                        partition.name, partition.lun, partition.first_lba, sectors,
                        human_bytes(sectors * sector_size as u64)),
                }));
                let path = Path::new(&out_dir)
                    .join(safe_partition_file_name(&partition.name, "bin"));
                let bytes = read_to_partition_file(
                    &mut fh,
                    partition.first_lba,
                    sectors,
                    partition.lun,
                    sector_size,
                    &partition.name,
                    &format!("{}.bin", partition.name),
                    &path,
                )
                .map_err(|e| error_exit("read", format!("回读 {} 失败：{e}", partition.name)))?;
                emit("log", serde_json::json!({
                    "message": format!("已保存 {}（{} 字节）", path.display(), bytes),
                }));
                written.push(serde_json::json!({
                    "partition": partition.name,
                    "path": path.display().to_string(),
                    "bytes": bytes,
                }));
            }
        }
        if written.is_empty() {
            return Err(error_exit("read", "没有任何分区被回读（名字对不上或扇区范围无效）"));
        }
        emit("result", serde_json::json!({ "out": out_dir, "files": written }));
        Ok(0)
    };
    run().unwrap_or_else(|code| code)
}

/// `edl sample`：对勾选分区做抽样回读校验（首部 / 1/4 / 1/2 / 3/4 / 尾部）。
///
/// 几秒出结果，但**不是完整校验** —— 整盘回读要再读一遍全部分区。
fn edl_sample_verify(args: &[String]) -> i32 {
    let Some(port) = opt_string(args, "port") else {
        return error_exit("invalid_input", "缺少 --port");
    };
    let mut names: Vec<String> = Vec::new();
    let mut index = 0usize;
    while index < args.len() {
        if args[index] == "--partition" {
            if let Some(name) = args.get(index + 1) {
                names.push(name.clone());
            }
            index += 2;
        } else {
            index += 1;
        }
    }
    let lun: u32 = match lun_or_err(args) { Ok(v) => v, Err(code) => return code };

    let run = || -> Result<i32, i32> {
        let (mut conn, sector_size, _) = open_edl(&port, args)?;
        let mut fh = firehose_for(&mut conn);
        resume_vip_if_requested(&mut fh, args)?;
        let partitions = match fetch_partitions(&mut fh, lun, sector_size) {
            Ok(p) => p,
            Err(e) => return Err(error_exit("gpt", format!("读取 GPT 失败：{e}"))),
        };
        let targets: Vec<kun_core::PartitionInfo> = if names.is_empty() {
            // 没点名就抽查前 8 个有实体范围的分区，避免一次读几十个分区。
            partitions.iter().filter(|p| p.sector_count() > 0).take(8).cloned().collect()
        } else {
            names.iter().filter_map(|n| find_partition(&partitions, n).cloned()).collect()
        };
        if targets.is_empty() {
            return Err(error_exit("sample", "没有可抽查的分区（名字对不上或还没有分区表）"));
        }
        let mut ok = 0usize;
        let mut failed = Vec::new();
        for partition in &targets {
            let sectors = partition.sector_count();
            if sectors == 0 {
                continue;
            }
            let mut probes = vec![partition.first_lba, partition.first_lba + sectors - 1];
            if sectors >= 4 {
                probes.push(partition.first_lba + sectors / 4);
                probes.push(partition.first_lba + sectors / 2);
                probes.push(partition.first_lba + (sectors * 3) / 4);
            }
            probes.sort_unstable();
            probes.dedup();
            let mut readable = true;
            for sector in probes {
                if fh
                    .read_to_byte_array(sector, 1, partition.lun, sector_size, "", "")
                    .is_err()
                {
                    readable = false;
                    break;
                }
            }
            if readable {
                ok += 1;
                emit("log", serde_json::json!({ "message": format!("{}：抽样可读 ✓", partition.name) }));
            } else {
                failed.push(partition.name.clone());
                emit("log", serde_json::json!({ "message": format!("{}：抽样读取失败 ✗", partition.name) }));
            }
        }
        emit("result", serde_json::json!({ "checked": targets.len(), "ok": ok, "failed": failed }));
        Ok(0)
    };
    run().unwrap_or_else(|code| code)
}

/// `edl erase-part`：擦除指定分区（写入全 0）。危险，必须 `--yes`。
fn edl_erase_partitions(args: &[String]) -> i32 {
    let Some(port) = opt_string(args, "port") else {
        return error_exit("invalid_input", "缺少 --port");
    };
    let mut names: Vec<String> = Vec::new();
    let mut index = 0usize;
    while index < args.len() {
        if args[index] == "--partition" {
            if let Some(name) = args.get(index + 1) {
                names.push(name.clone());
            }
            index += 2;
        } else {
            index += 1;
        }
    }
    if names.is_empty() {
        return error_exit("invalid_input", "至少给一个 --partition <分区名>");
    }
    if let Some(code) = require_yes(args, "擦除分区", "擦除后这些分区上的数据不可恢复") {
        return code;
    }
    let lun: u32 = match lun_or_err(args) { Ok(v) => v, Err(code) => return code };

    let run = || -> Result<i32, i32> {
        let (mut conn, sector_size, _) = open_edl(&port, args)?;
        // 先用临时 client 读分区表（不需要总进度）
        let partitions = {
            let mut fh = firehose_for(&mut conn);
            resume_vip_if_requested(&mut fh, args)?;
            match fetch_partitions(&mut fh, lun, sector_size) {
                Ok(p) => p,
                Err(e) => return Err(error_exit("gpt", format!("读取 GPT 失败：{e}"))),
            }
        };
        // 保护分区：即使点名了也拦下来，避免把校准/基带指纹一起清掉。
        let protected = if has_flag(args, "no-protect") {
            Vec::new()
        } else {
            names
                .iter()
                .filter(|n| {
                    let normalized = kun_storage::maintenance::normalize_partition_name(n);
                    kun_storage::maintenance::protected_partition_names()
                        .contains(&normalized.as_str())
                })
                .cloned()
                .collect::<Vec<_>>()
        };
        for name in &protected {
            emit("log", serde_json::json!({
                "message": format!("跳过保护分区 {name}（确实要擦就加 --no-protect）"),
            }));
        }
        let attempted: Vec<&String> = names.iter().filter(|n| !protected.contains(n)).collect();
        let total_parts = attempted.len();
        if total_parts == 0 {
            return Err(error_exit("erase", "没有可擦除的分区（全部是保护分区）"));
        }
        // 大进度条的数据源：擦除也有「第几个 / 共几个」+ 当前分区 fraction。
        emit_total_progress(0, total_parts, 0.0, "");
        let done_parts = Arc::new(AtomicUsize::new(0));
        let current_label = Arc::new(Mutex::new(String::new()));
        let mut fh = firehose_for_with_total_progress(
            &mut conn,
            done_parts.clone(),
            total_parts,
            current_label.clone(),
        );
        if opt_string(args, "vip-digest").is_some() {
            fh.resume_oplus_vip(&opt_string(args, "vip-digest").unwrap_or_default());
        }
        let mut erased = Vec::new();
        for name in attempted {
            if let Ok(mut label) = current_label.lock() {
                *label = name.clone();
            }
            emit_total_progress(done_parts.load(Ordering::Relaxed), total_parts, 0.0, name);
            let Some(partition) = find_partition(&partitions, name).cloned() else {
                emit("log", serde_json::json!({ "message": format!("跳过 {name}：分区表里没有这个分区") }));
                let done = done_parts.fetch_add(1, Ordering::Relaxed) + 1;
                emit_total_progress(done, total_parts, 0.0, "");
                continue;
            };
            let sectors = partition.sector_count();
            if sectors == 0 {
                let done = done_parts.fetch_add(1, Ordering::Relaxed) + 1;
                emit_total_progress(done, total_parts, 0.0, "");
                continue;
            }
            emit("log", serde_json::json!({
                "message": format!("擦除 {}：LUN {} 扇区 {} 起 {} 个（{}）",
                    partition.name, partition.lun, partition.first_lba, sectors,
                    human_bytes(sectors * sector_size as u64)),
            }));
            fh.erase(
                partition.first_lba,
                sectors,
                partition.lun,
                sector_size,
                &partition.name,
                &format!("{}.bin", partition.name),
            )
            .map_err(|e| error_exit("erase", format!("擦除 {} 失败：{e}", partition.name)))?;
            let done = done_parts.fetch_add(1, Ordering::Relaxed) + 1;
            emit_total_progress(done, total_parts, 0.0, "");
            erased.push(partition.name);
        }
        emit_total_progress(total_parts, total_parts, 1.0, "");
        if erased.is_empty() {
            return Err(error_exit("erase", "没有任何分区被擦除"));
        }
        emit("result", serde_json::json!({ "erased": erased }));
        Ok(0)
    };
    run().unwrap_or_else(|code| code)
}

/// `edl format-disk`：清空所选 LUN 的**数据区**（主/备 GPT 原样保留）。
fn edl_format_disk(args: &[String]) -> i32 {
    let Some(port) = opt_string(args, "port") else {
        return error_exit("invalid_input", "缺少 --port");
    };
    if let Some(code) = require_yes(args, "格式化磁盘", "所选 LUN 的全部数据区会被清空（分区表保留）") {
        return code;
    }
    let lun: u32 = match lun_or_err(args) { Ok(v) => v, Err(code) => return code };
    let run = || -> Result<i32, i32> {
        let (mut conn, sector_size, lun0) = open_edl(&port, args)?;
        let mut fh = firehose_for(&mut conn);
        resume_vip_if_requested(&mut fh, args)?;
        let bytes = if lun == 0 { lun0 } else { None }
            .or_else(|| fh.get_storage_info(lun).ok().filter(|&b| b > 0));
        let Some(bytes) = bytes else {
            return Err(error_exit(
                "capacity",
                format!("LUN {lun} 容量未知 —— 不猜容量，拒绝格式化（fail-closed）"),
            ));
        };
        let total_sectors = bytes / sector_size as u64;
        // 数据区 = 分区表之后到备份表之前：主 GPT 在 LBA 0 起（UFS 6 扇区 / eMMC 34 扇区），
        // 备份表在盘尾占同样多扇区（与 C++ formatDisk 的 headKeep/tailKeep 同口径）。
        let gpt_sectors = kun_storage::gpt::primary_gpt_sector_count(sector_size);
        let start = gpt_sectors;
        let reserved_tail = gpt_sectors;
        if total_sectors <= start + reserved_tail {
            return Err(error_exit("capacity", "LUN 容量过小，没有可格式化的数据区"));
        }
        let count = total_sectors - start - reserved_tail;
        emit("log", serde_json::json!({
            "message": format!("格式化 LUN {lun}：扇区 {start} 起 {count} 个（{}），主/备 GPT 保留",
                human_bytes(count * sector_size as u64)),
        }));
        fh.erase(start, count, lun, sector_size, "", "")
            .map_err(|e| error_exit("erase", e))?;
        emit("result", serde_json::json!({ "lun": lun, "sectors": count, "formatted": true }));
        Ok(0)
    };
    run().unwrap_or_else(|code| code)
}

/// `edl erase-lun`：整盘清零（连分区表一起清）。最危险的一条，必须 `--yes`。
fn edl_erase_lun(args: &[String]) -> i32 {
    let Some(port) = opt_string(args, "port") else {
        return error_exit("invalid_input", "缺少 --port");
    };
    if let Some(code) = require_yes(
        args,
        "整盘清零",
        "该 LUN 的**全部扇区**（含分区表）会被清空，清完必须先写回 GPT 才能再刷机",
    ) {
        return code;
    }
    let lun: u32 = match lun_or_err(args) { Ok(v) => v, Err(code) => return code };
    let run = || -> Result<i32, i32> {
        let (mut conn, sector_size, lun0) = open_edl(&port, args)?;
        let mut fh = firehose_for(&mut conn);
        resume_vip_if_requested(&mut fh, args)?;
        let bytes = if lun == 0 { lun0 } else { None }
            .or_else(|| fh.get_storage_info(lun).ok().filter(|&b| b > 0));
        let Some(bytes) = bytes else {
            return Err(error_exit(
                "capacity",
                format!("LUN {lun} 容量未知 —— 不猜容量，拒绝整盘清零（fail-closed）"),
            ));
        };
        let total_sectors = bytes / sector_size as u64;
        emit("log", serde_json::json!({
            "message": format!("整盘清零 LUN {lun}：{total_sectors} 个扇区（{}），含分区表",
                human_bytes(bytes)),
        }));
        fh.erase(0, total_sectors, lun, sector_size, "", "")
            .map_err(|e| error_exit("erase", e))?;
        emit("result", serde_json::json!({ "lun": lun, "sectors": total_sectors, "erased": true }));
        Ok(0)
    };
    run().unwrap_or_else(|code| code)
}

/// `edl read-version`：从设备分区里解析品牌 / 机型 / Android 版本 / 安全补丁（只读）。
///
/// 移植自 C++ `EdlWorker::readSystemVersionInfo`：先试 super 动态分区，
/// 失败再逐个试 my_manifest / odm / my_product / vendor / product / system_ext / system。
fn edl_read_version(args: &[String]) -> i32 {
    let Some(port) = opt_string(args, "port") else {
        return error_exit("invalid_input", "缺少 --port");
    };
    let lun: u32 = match lun_or_err(args) { Ok(v) => v, Err(code) => return code };
    let run = || -> Result<i32, i32> {
        let (mut conn, sector_size, _) = open_edl(&port, args)?;
        let mut fh = firehose_for(&mut conn);
        resume_vip_if_requested(&mut fh, args)?;
        let partitions = match fetch_partitions(&mut fh, lun, sector_size) {
            Ok(p) => p,
            Err(e) => return Err(error_exit("gpt", format!("读取 GPT 失败：{e}"))),
        };

        // 版本读取要走大量分散的小读；按扇区对齐后一次读一块，再按字节偏移裁切。
        //
        // 用 `RefCell` 包住 Firehose 句柄：`sysver` 要的是 `Fn` 读取器，而真实读是
        // 有状态的（每次发一条 read XML）。`Cell` 语义在这里是安全的 —— 读取回调
        // 由 `sysver` 串行调用，不会有重入。
        let cell = std::cell::RefCell::new(&mut fh);
        let read = |part: &kun_core::PartitionInfo,
                    offset: u64,
                    length: u32|
         -> std::result::Result<Vec<u8>, kun_core::Error> {
            let total = part.sector_count() * sector_size as u64;
            if length == 0 || offset > total || length as u64 > total - offset {
                return Err(kun_core::Error::invalid_input("读取范围超出分区"));
            }
            let aligned_start = offset / sector_size as u64 * sector_size as u64;
            let end = offset + length as u64;
            let aligned_end = end.div_ceil(sector_size as u64) * sector_size as u64;
            let count = (aligned_end - aligned_start) / sector_size as u64;
            let mut handle = cell.borrow_mut();
            let raw = handle.read_to_byte_array(
                part.first_lba + aligned_start / sector_size as u64,
                count,
                part.lun,
                sector_size,
                &part.name,
                &format!("{}.img", part.name),
            )?;
            let from = (offset - aligned_start) as usize;
            let to = from + length as usize;
            raw.get(from..to)
                .map(|s| s.to_vec())
                .ok_or_else(|| kun_core::Error::protocol("回读数据长度不足"))
        };

        let mut info = kun_storage::sysver::SystemVersionInfo::default();
        let mut found = false;
        if let Some(super_part) = find_partition(&partitions, "super").cloned() {
            emit("log", serde_json::json!({ "message": "解析 super 动态分区元数据…" }));
            let bytes = super_part.sector_count() * sector_size as u64;
            let reader = |offset: u64, length: u32| read(&super_part, offset, length);
            match kun_storage::sysver::read_super(&reader, bytes, None) {
                Ok(v) => {
                    info = v;
                    found = true;
                }
                Err(e) => emit("log", serde_json::json!({
                    "message": format!("super 解析失败（继续试物理分区）：{e}"),
                })),
            }
        }
        if !found {
            for base in [
                "my_manifest", "odm", "my_product", "vendor", "product", "system_ext", "system",
            ] {
                let Some(part) = find_partition(&partitions, base).cloned() else { continue };
                emit("log", serde_json::json!({
                    "message": format!("解析 {} 版本信息…", part.name),
                }));
                let bytes = part.sector_count() * sector_size as u64;
                let reader = |offset: u64, length: u32| read(&part, offset, length);
                if let Ok(v) = kun_storage::sysver::read_physical(&reader, bytes) {
                    info = v;
                    found = true;
                    break;
                }
            }
        }
        if !found || info.is_empty() {
            return Err(error_exit("sysver", "设备分区中未识别到系统版本属性"));
        }
        emit("result", serde_json::json!({
            "brand": info.brand,
            "marketName": info.market_name,
            "model": info.model,
            "device": info.device,
            "androidVersion": info.android_version,
            "systemVersion": info.system_version,
            "securityPatch": info.security_patch,
            "fingerprint": info.fingerprint,
        }));
        emit("log", serde_json::json!({
            "message": format!(
                "{} {}｜Android {}｜{}｜补丁 {}",
                info.brand,
                if info.market_name.is_empty() { &info.model } else { &info.market_name },
                info.android_version,
                info.system_version,
                info.security_patch,
            )
        }));
        Ok(0)
    };
    run().unwrap_or_else(|code| code)
}

/// `edl write-gpt`：把 `gpt_mainN.bin` 写回所选 LUN 的起始扇区。必须 `--yes`。
fn edl_write_gpt(args: &[String]) -> i32 {
    let Some(port) = opt_string(args, "port") else {
        return error_exit("invalid_input", "缺少 --port");
    };
    let Some(file) = opt_string(args, "file") else {
        return error_exit("invalid_input", "缺少 --file <gpt_mainN.bin>");
    };
    if let Some(code) = require_yes(args, "写回 GPT", "分区表会被覆盖，写错会让设备认不到分区") {
        return code;
    }
    let lun: u32 = match lun_or_err(args) { Ok(v) => v, Err(code) => return code };
    // 先在本地把文件读进来并校验成合法 GPT，再开串口 —— 文件有问题时不该
    // 白白握手一次设备（真机上握手失败还会把设备留在 Firehose 里）。
    let expected_sector = opt::<u32>(args, "sector-size")
        .filter(|&s| s >= 512)
        .unwrap_or(if matches!(storage_arg(args), kun_core::StorageType::Emmc) { 512 } else { 4096 });
    let raw = match std::fs::read(&file) {
        Ok(raw) => raw,
        Err(e) => return error_exit("io", format!("读取 {file} 失败：{e}")),
    };
    if let Err(e) = kun_storage::gpt::parse_gpt(&raw, expected_sector, lun) {
        return error_exit(
            "gpt",
            format!("{file} 不是合法的 GPT（扇区大小 {expected_sector}）：{e}"),
        );
    }
    let run = || -> Result<i32, i32> {
        let (mut conn, sector_size, _) = open_edl(&port, args)?;
        let sectors = raw.len() as u64 / sector_size as u64;
        if sectors == 0 {
            return Err(error_exit("gpt", "文件小于一个扇区"));
        }
        let mut fh = firehose_for(&mut conn);
        resume_vip_if_requested(&mut fh, args)?;
        emit("log", serde_json::json!({
            "message": format!("写入 GPT：{file} → LUN {lun} 扇区 0 起 {sectors} 个"),
        }));
        let mut cursor = std::io::Cursor::new(raw);
        let size = cursor.get_ref().len() as u64;
        fh.program(&mut cursor, size, 0, sectors, lun, sector_size, "", "gpt.bin")
            .map_err(|e| error_exit("program", e))?;
        emit("result", serde_json::json!({ "lun": lun, "file": file, "sectors": sectors }));
        Ok(0)
    };
    run().unwrap_or_else(|code| code)
}

/// `edl baseband-backup`：一键回读 modem / modemst1 / modemst2 / fsg / fsc / bluetooth。
fn edl_baseband_backup(args: &[String]) -> i32 {
    let Some(port) = opt_string(args, "port") else {
        return error_exit("invalid_input", "缺少 --port");
    };
    let Some(out_dir) = opt_string(args, "out") else {
        return error_exit("invalid_input", "缺少 --out <备份目录>");
    };
    let run = || -> Result<i32, i32> {
        let (mut conn, sector_size, _) = open_edl(&port, args)?;
        std::fs::create_dir_all(&out_dir)
            .map_err(|e| error_exit("io", format!("创建备份目录 {out_dir} 失败：{e}")))?;
        let mut files = Vec::new();
        {
            let mut fh = firehose_for(&mut conn);
            resume_vip_if_requested(&mut fh, args)?;
            // F2：基带分区散落在多个 LUN（TB-J607F：modem/bluetooth 在 LUN4，
            // modemst1/2 + fsg/fsc 在 LUN5），扫描全部 LUN 而不是只看 LUN0。
            let (partitions, missing) = find_partitions_across_luns(
                &mut fh,
                target_luns(args),
                sector_size,
                kun_storage::maintenance::baseband_backup_partition_names(),
            )
            .map_err(|e| error_exit("gpt", format!("读取 GPT 失败：{e}")))?;
            if partitions.is_empty() {
                return Err(error_exit(
                    "gpt",
                    "没有找到基带相关分区（modem / modemst1 / modemst2 / fsg / fsc / bluetooth）",
                ));
            }
            if !missing.is_empty() {
                emit("log", serde_json::json!({
                    "message": format!("本机没有这些基带分区：{}", missing.join(" / ")),
                }));
            }
            for partition in partitions {
                let sectors = partition.sector_count();
                if sectors == 0 {
                    continue;
                }
                let path = Path::new(&out_dir)
                    .join(safe_partition_file_name(&partition.name, "bin"));
                let bytes = read_to_partition_file(
                    &mut fh,
                    partition.first_lba,
                    sectors,
                    partition.lun,
                    sector_size,
                    &partition.name,
                    &format!("{}.bin", partition.name),
                    &path,
                )
                .map_err(|e| error_exit("read", format!("回读 {} 失败：{e}", partition.name)))?;
                emit("log", serde_json::json!({
                    "message": format!("已备份 {}（{}）", path.display(), human_bytes(bytes)),
                }));
                files.push(serde_json::json!({
                    "partition": partition.name,
                    "path": path.display().to_string(),
                    "bytes": bytes,
                }));
            }
        }
        emit("result", serde_json::json!({ "out": out_dir, "files": files }));
        Ok(0)
    };
    run().unwrap_or_else(|code| code)
}

/// `edl oem-unlock`：把 devinfo 的解锁开关置 1（偏移 0x1F4）后重启。
fn edl_oem_unlock(args: &[String]) -> i32 {
    let Some(port) = opt_string(args, "port") else {
        return error_exit("invalid_input", "缺少 --port");
    };
    if let Some(code) = require_yes(args, "强开 OEM 解锁", "devinfo 会被改写并重启设备") {
        return code;
    }
    let run = || -> Result<i32, i32> {
        let (mut conn, sector_size, _) = open_edl(&port, args)?;
        let mut fh = firehose_for(&mut conn);
        resume_vip_if_requested(&mut fh, args)?;
        // F3：devinfo 不一定在 LUN0（TB-J607F 在 LUN4）。不指定 --lun 时跨 LUN 找。
        let devinfo = match find_partition_across_luns(
            &mut fh,
            target_luns(args),
            sector_size,
            "devinfo",
        ) {
            Ok(p) => p,
            Err(e) => return Err(error_exit("gpt", format!("{e} —— 该功能仅支持带 devinfo 的机型"))),
        };
        let mut sector = fh
            .read_to_byte_array(devinfo.first_lba, 1, devinfo.lun, sector_size, "devinfo", "devinfo.bin")
            .map_err(|e| error_exit("read", format!("读取 devinfo 失败：{e}")))?;
        match kun_storage::maintenance::apply_devinfo_unlock(&mut sector) {
            Ok(kun_storage::maintenance::DevinfoUnlockResult::AlreadyUnlocked) => {
                emit("result", serde_json::json!({ "unlock": true, "changed": false,
                    "note": "OEM 解锁已处于开启状态，无需修改" }));
                return Ok(0);
            }
            Ok(_) => {}
            Err(e) => return Err(error_exit("devinfo", e)),
        }
        emit("log", serde_json::json!({
            "message": format!("devinfo 解锁字节（偏移 0x{:x}）已置 1，写回设备…",
                kun_storage::maintenance::DEVINFO_UNLOCK_BYTE_OFFSET),
        }));
        let size = sector.len() as u64;
        let mut cursor = std::io::Cursor::new(sector);
        fh.program(&mut cursor, size, devinfo.first_lba, 1, devinfo.lun, sector_size, "devinfo", "devinfo.bin")
            .map_err(|e| error_exit("program", format!("写回 devinfo 失败：{e}")))?;
        // 解锁字节已落盘：重启失败不否定解锁结果（否则用户以为没生效）。
        match fh.reboot(false) {
            Ok(acked) => emit("result", serde_json::json!({ "unlock": true, "changed": true, "rebootAck": acked })),
            Err(e) => emit("result", serde_json::json!({
                "unlock": true,
                "changed": true,
                "rebootAck": false,
                "note": format!("OEM 解锁已开启，但自动重启失败（{e}）—— 请手动重启设备"),
            })),
        }
        Ok(0)
    };
    run().unwrap_or_else(|code| code)
}

/// misc 分区在哪：BCB 就在 misc 的起始扇区。
fn need_misc(
    fh: &mut FirehoseClient<'_, SerialPortTransport>,
    lun: u32,
    sector_size: u32,
) -> Result<kun_core::PartitionInfo, String> {
    let partitions = fetch_partitions(fh, lun, sector_size)?;
    find_partition(&partitions, "misc")
        .cloned()
        .ok_or_else(|| "分区表里没有 misc 分区（BCB 维护需要有 misc）".to_string())
}

/// `edl check-bcb`：读 misc 首扇区，看有没有遗留的启动命令（只读）。
fn edl_check_bcb(args: &[String]) -> i32 {
    let Some(port) = opt_string(args, "port") else {
        return error_exit("invalid_input", "缺少 --port");
    };
    let lun: u32 = match lun_or_err(args) { Ok(v) => v, Err(code) => return code };
    let run = || -> Result<i32, i32> {
        let (mut conn, sector_size, _) = open_edl(&port, args)?;
        let mut fh = firehose_for(&mut conn);
        resume_vip_if_requested(&mut fh, args)?;
        let misc = match need_misc(&mut fh, lun, sector_size) {
            Ok(p) => p,
            Err(e) => return Err(error_exit("gpt", e)),
        };
        let block = fh
            .read_to_byte_array(misc.first_lba, 1, misc.lun, sector_size, "misc", "misc.bin")
            .map_err(|e| error_exit("read", format!("读取 misc 失败：{e}")))?;
        let command = kun_storage::maintenance::read_bcb_command(&block);
        if command.is_empty() {
            emit("log", serde_json::json!({ "message": "BCB 干净：没有遗留启动命令" }));
        } else {
            emit("log", serde_json::json!({
                "message": format!("发现 BCB 残留：{command}（设备下次开机会进这个目标）"),
            }));
        }
        emit("result", serde_json::json!({ "command": command, "residual": !command.is_empty() }));
        Ok(0)
    };
    run().unwrap_or_else(|code| code)
}

/// `edl clear-bcb`：清掉 misc 的启动命令并回读确认。必须 `--yes`。
fn edl_clear_bcb(args: &[String]) -> i32 {
    let Some(port) = opt_string(args, "port") else {
        return error_exit("invalid_input", "缺少 --port");
    };
    if let Some(code) = require_yes(args, "清除 BCB 残留", "misc 首扇区的启动命令会被清零") {
        return code;
    }
    let lun: u32 = match lun_or_err(args) { Ok(v) => v, Err(code) => return code };
    let run = || -> Result<i32, i32> {
        let (mut conn, sector_size, _) = open_edl(&port, args)?;
        let mut fh = firehose_for(&mut conn);
        resume_vip_if_requested(&mut fh, args)?;
        let misc = match need_misc(&mut fh, lun, sector_size) {
            Ok(p) => p,
            Err(e) => return Err(error_exit("gpt", e)),
        };
        let mut block = fh
            .read_to_byte_array(misc.first_lba, 1, misc.lun, sector_size, "misc", "misc.bin")
            .map_err(|e| error_exit("read", format!("读取 misc 失败：{e}")))?;
        let before = kun_storage::maintenance::read_bcb_command(&block);
        if before.is_empty() {
            emit("result", serde_json::json!({ "cleared": false, "note": "BCB 本来就没有残留命令" }));
            return Ok(0);
        }
        // 只清命令区（0..32），分区其余内容原样保留。
        for byte in block.iter_mut().take(kun_storage::maintenance::BCB_COMMAND_BYTES) {
            *byte = 0;
        }
        let size = block.len() as u64;
        let mut cursor = std::io::Cursor::new(block);
        fh.program(&mut cursor, size, misc.first_lba, 1, misc.lun, sector_size, "misc", "misc.bin")
            .map_err(|e| error_exit("program", format!("写回 misc 失败：{e}")))?;
        // 回读确认：写后必须再读一次，不能只信 write 的 ACK。
        let verify = fh
            .read_to_byte_array(misc.first_lba, 1, misc.lun, sector_size, "misc", "misc.bin")
            .map_err(|e| error_exit("read", format!("回读 misc 失败：{e}")))?;
        let after = kun_storage::maintenance::read_bcb_command(&verify);
        if !after.is_empty() {
            return Err(error_exit(
                "verify",
                format!("已写入但回读仍有残留命令「{after}」—— 请勿重启，重新执行一次"),
            ));
        }
        emit("log", serde_json::json!({
            "message": format!("BCB 已清除（原命令「{before}」），回读确认干净"),
        }));
        emit("result", serde_json::json!({ "cleared": true, "previous": before }));
        Ok(0)
    };
    run().unwrap_or_else(|code| code)
}

/// `edl factory-reset`：擦除 userdata + metadata（等价于系统设置里的恢复出厂）。
fn edl_factory_reset(args: &[String]) -> i32 {
    let Some(port) = opt_string(args, "port") else {
        return error_exit("invalid_input", "缺少 --port");
    };
    if let Some(code) = require_yes(
        args,
        "恢复出厂",
        "userdata 与 metadata 会被擦除（用户数据全部丢失）",
    ) {
        return code;
    }
    let lun: u32 = match lun_or_err(args) { Ok(v) => v, Err(code) => return code };
    let run = || -> Result<i32, i32> {
        let (mut conn, sector_size, _) = open_edl(&port, args)?;
        let mut fh = firehose_for(&mut conn);
        resume_vip_if_requested(&mut fh, args)?;
        let partitions = match fetch_partitions(&mut fh, lun, sector_size) {
            Ok(p) => p,
            Err(e) => return Err(error_exit("gpt", format!("读取 GPT 失败：{e}"))),
        };
        let selection = kun_storage::maintenance::match_partition_preset(
            partitions.iter().map(|p| p.name.as_str()),
            kun_storage::maintenance::factory_reset_partition_names(),
        );
        if selection.matched.is_empty() {
            return Err(error_exit("gpt", "没有找到 userdata / metadata 分区"));
        }
        for name in &selection.missing {
            emit("log", serde_json::json!({
                "message": format!("本机没有 {name} 分区，跳过"),
            }));
        }
        let mut erased = Vec::new();
        for name in &selection.matched {
            let Some(partition) = find_partition(&partitions, name).cloned() else { continue };
            let sectors = partition.sector_count();
            if sectors == 0 {
                continue;
            }
            emit("log", serde_json::json!({
                "message": format!("擦除 {}（{}）…", partition.name,
                    human_bytes(sectors * sector_size as u64)),
            }));
            fh.erase(
                partition.first_lba,
                sectors,
                partition.lun,
                sector_size,
                &partition.name,
                &format!("{}.bin", partition.name),
            )
            .map_err(|e| error_exit("erase", format!("擦除 {} 失败：{e}", partition.name)))?;
            erased.push(partition.name);
        }
        emit("result", serde_json::json!({ "erased": erased, "factoryReset": true }));
        Ok(0)
    };
    run().unwrap_or_else(|code| code)
}

// ═══════════════════════════════════════════════════════════════════════════
//  敏感分区读写（persist / modem / modemst / fsg / fsc / devinfo …）
//
//  这一组和别的维护命令的关键区别：**必须先备份，备份失败就不许写**。
//  persist 存射频校准、传感器标定、MAC；modem 存基带与 NV。写错不是重刷能救的。
//
//  三条硬规则（都在 kun-storage::senspart 里单测过）：
//    1. 写前必须读全量并落盘，失败即中止；
//    2. 新内容长度必须等于分区容量（敏感分区不接受半截写入）；
//    3. 写完立刻回读逐字节比对，不一致就报「可能已损坏」。
// ═══════════════════════════════════════════════════════════════════════════

/// `edl sens-read`：把敏感分区完整读出来备份（只读，最安全的入口）。
fn edl_sens_read(args: &[String]) -> i32 {
    let Some(port) = opt_string(args, "port") else {
        return error_exit("invalid_input", "缺少 --port");
    };
    let Some(partition_name) = opt_string(args, "partition") else {
        return error_exit("invalid_input", "缺少 --partition <分区名>（如 persist）");
    };
    let out = opt_string(args, "out").unwrap_or_else(|| ".".to_string());

    let run = || -> Result<i32, i32> {
        let (mut conn, sector_size, _) = open_edl(&port, args)?;
        let mut fh = firehose_for(&mut conn);
        resume_vip_if_requested(&mut fh, args)?;
        let part = match find_partition_across_luns(
            &mut fh,
            target_luns(args),
            sector_size,
            &partition_name,
        ) {
            Ok(p) => p,
            Err(e) => return Err(error_exit("gpt", e)),
        };
        let sectors = part.sector_count();
        if sectors == 0 {
            return Err(error_exit("gpt", format!("{partition_name} 扇区范围无效")));
        }
        let capacity = sectors * sector_size as u64;
        emit("log", serde_json::json!({
            "message": format!("读取 {}：LUN {} 起始扇区 {} 共 {} 扇区（{}）",
                part.name, part.lun, part.first_lba, sectors, human_bytes(capacity)),
        }));
        std::fs::create_dir_all(&out)
            .map_err(|e| error_exit("io", format!("创建目录 {out} 失败：{e}")))?;
        let stamp = local_stamp();
        let path = kun_storage::senspart::unique_backup_path(Path::new(&out), &part.name, &stamp);
        let bytes = read_to_partition_file(
            &mut fh,
            part.first_lba,
            sectors,
            part.lun,
            sector_size,
            &part.name,
            &format!("{}.bin", part.name),
            &path,
        )
        .map_err(|e| error_exit("read", format!("读取 {} 失败：{e}", part.name)))?;
        if bytes != capacity {
            emit("log", serde_json::json!({
                "message": format!("警告：读回 {} 字节，与分区容量 {} 字节不一致", bytes, capacity),
            }));
        }
        emit("log", serde_json::json!({
            "message": format!("已备份 → {}（{} 字节）", path.display(), bytes),
        }));
        if file_looks_blank(&path) {
            emit("log", serde_json::json!({
                "message": "注意：读到的内容全是 0x00 或 0xFF —— 可能是空分区或读取失败，别把它当有效备份",
            }));
        }
        if kun_storage::senspart::is_sensitive(&part.name) {
            emit("log", serde_json::json!({
                "message": format!("{} 是敏感分区，请妥善保管这份备份（丢了只能返厂）", part.name),
            }));
        }
        emit("result", serde_json::json!({
            "partition": part.name,
            "path": path.display().to_string(),
            "bytes": bytes,
            "capacity": capacity,
            "sensitive": kun_storage::senspart::is_sensitive(&part.name),
        }));
        Ok(0)
    };
    run().unwrap_or_else(|code| code)
}

/// `edl sens-write`：把备份文件写回敏感分区（强制备份 + 长度校验 + 回读比对）。
fn edl_sens_write(args: &[String]) -> i32 {
    let Some(port) = opt_string(args, "port") else {
        return error_exit("invalid_input", "缺少 --port");
    };
    let Some(partition_name) = opt_string(args, "partition") else {
        return error_exit("invalid_input", "缺少 --partition <分区名>");
    };
    let Some(file) = opt_string(args, "file") else {
        return error_exit("invalid_input", "缺少 --file <要写入的分区镜像>");
    };
    let backup_dir = opt_string(args, "backup-dir").unwrap_or_else(|| ".".to_string());
    if let Some(code) = require_yes(
        args,
        &format!("写入 {partition_name}"),
        "敏感分区写入不可逆，写错会失去信号或无法开机",
    ) {
        return code;
    }

    // 先在本地把镜像读进来（文件有问题就不该握手设备）
    let payload = match std::fs::read(&file) {
        Ok(v) => v,
        Err(e) => return error_exit("io", format!("读取 {file} 失败：{e}")),
    };

    let run = || -> Result<i32, i32> {
        let (mut conn, sector_size, _) = open_edl(&port, args)?;
        let mut fh = firehose_for(&mut conn);
        resume_vip_if_requested(&mut fh, args)?;
        let part = match find_partition_across_luns(
            &mut fh,
            target_luns(args),
            sector_size,
            &partition_name,
        ) {
            Ok(p) => p,
            Err(e) => return Err(error_exit("gpt", e)),
        };
        let sectors = part.sector_count();
        if sectors == 0 {
            return Err(error_exit("gpt", format!("{partition_name} 扇区范围无效")));
        }
        let capacity = sectors * sector_size as u64;

        // 规则 2：长度校验（敏感分区必须整分区）
        let sensitive = kun_storage::senspart::is_sensitive(&part.name);
        if let Err(e) =
            kun_storage::senspart::validate_write(&part.name, payload.len(), capacity, sensitive)
        {
            return Err(error_exit("validate", e));
        }

        // 规则 1：强制备份 —— 读原内容并落盘，失败即中止
        emit("log", serde_json::json!({
            "message": format!("写入前备份原 {} 内容（{}）…", part.name, human_bytes(capacity)),
        }));
        let original = fh
            .read_to_byte_array(
                part.first_lba,
                sectors,
                part.lun,
                sector_size,
                &part.name,
                &format!("{}.bin", part.name),
            )
            .map_err(|e| error_exit("read", format!("备份读取 {} 失败：{e}", part.name)))?;
        std::fs::create_dir_all(&backup_dir)
            .map_err(|e| error_exit("io", format!("创建备份目录 {backup_dir} 失败：{e}")))?;
        let stamp = local_stamp();
        let backup = kun_storage::senspart::unique_backup_path(
            Path::new(&backup_dir),
            &part.name,
            &stamp,
        );
        std::fs::write(&backup, &original).map_err(|e| {
            error_exit(
                "io",
                format!("备份写入失败（{}）—— 已中止，未改动设备", e),
            )
        })?;
        emit("log", serde_json::json!({
            "message": format!("原内容已备份 → {}", backup.display()),
        }));

        // 写入
        emit("log", serde_json::json!({
            "message": format!("写入 {}：{} → LUN {} 起始扇区 {}（{} 扇区）",
                part.name, file, part.lun, part.first_lba, sectors),
        }));
        let mut cursor = std::io::Cursor::new(payload.clone());
        let size = payload.len() as u64;
        fh.program(
            &mut cursor,
            size,
            part.first_lba,
            sectors,
            part.lun,
            sector_size,
            &part.name,
            &format!("{}.bin", part.name),
        )
        .map_err(|e| error_exit("program", format!("写入 {} 失败：{e}", part.name)))?;

        // 规则 3：回读逐字节比对
        emit("log", serde_json::json!({ "message": "回读校验…" }));
        let readback = fh
            .read_to_byte_array(
                part.first_lba,
                sectors,
                part.lun,
                sector_size,
                &part.name,
                &format!("{}.bin", part.name),
            )
            .map_err(|e| error_exit("read", format!("回读 {} 失败：{e}", part.name)))?;
        let outcome = kun_storage::senspart::verify(&payload, &readback);
        emit("log", serde_json::json!({
            "message": outcome.describe(&part.name),
            "ok": outcome.is_ok(),
        }));
        if !outcome.is_ok() {
            return Err(error_exit(
                "verify",
                format!("{}；原始备份在 {}", outcome.describe(&part.name), backup.display()),
            ));
        }

        emit("result", serde_json::json!({
            "partition": part.name,
            "file": file,
            "bytes": payload.len(),
            "backup": backup.display().to_string(),
            "verified": true,
        }));
        Ok(0)
    };
    run().unwrap_or_else(|code| code)
}

/// `edl sens-inspect`：十六进制查看敏感分区内容（只读，判断是否空白/损坏）。
fn edl_sens_inspect(args: &[String]) -> i32 {
    let Some(port) = opt_string(args, "port") else {
        return error_exit("invalid_input", "缺少 --port");
    };
    let Some(partition_name) = opt_string(args, "partition") else {
        return error_exit("invalid_input", "缺少 --partition <分区名>");
    };
    let max_bytes: usize = opt(args, "bytes").unwrap_or(256);
    let lun: u32 = match lun_or_err(args) { Ok(v) => v, Err(code) => return code };

    let run = || -> Result<i32, i32> {
        let (mut conn, sector_size, _) = open_edl(&port, args)?;
        let mut fh = firehose_for(&mut conn);
        resume_vip_if_requested(&mut fh, args)?;
        let partitions = match fetch_partitions(&mut fh, lun, sector_size) {
            Ok(p) => p,
            Err(e) => return Err(error_exit("gpt", format!("读取 GPT 失败：{e}"))),
        };
        let Some(part) = find_partition(&partitions, &partition_name).cloned() else {
            return Err(error_exit("gpt", format!("分区表里没有 {partition_name}")));
        };
        let sectors_needed = ((max_bytes as u64).div_ceil(sector_size as u64)).max(1);
        let data = fh
            .read_to_byte_array(
                part.first_lba,
                sectors_needed,
                part.lun,
                sector_size,
                &part.name,
                &format!("{}.bin", part.name),
            )
            .map_err(|e| error_exit("read", format!("读取失败：{e}")))?;
        let dump = kun_storage::senspart::hex_dump(&data, max_bytes);
        for line in dump.lines() {
            emit("log", serde_json::json!({ "message": line }));
        }
        emit("result", serde_json::json!({
            "partition": part.name,
            "blank": kun_storage::senspart::looks_blank(&data),
            "head": dump,
        }));
        Ok(0)
    };
    run().unwrap_or_else(|code| code)
}

/// 解析物理偏移参数：`--offset` 接受十进制或 `0x` 十六进制。
fn parse_offset(args: &[String], name: &str) -> Option<u64> {
    let raw = opt_string(args, name)?;
    let text = raw.trim();
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok()
    } else {
        text.parse::<u64>().ok()
    }
}

/// `edl ro`：按**物理偏移**回读（GPT 被清空时唯一能读的路径）。
///
/// ```text
/// kunclient-cli edl ro --port COM3 --offset 0x400000 --length 0x100000 --out dump.bin
/// kunclient-cli edl ro --port COM3 --offset 1 --sectors 34 --lun 0 --out gpt_head.bin
/// ```
///
/// 只读，不需要 `--yes`。
fn edl_raw_read(args: &[String]) -> i32 {
    let Some(port) = opt_string(args, "port") else {
        return error_exit("invalid_input", "缺少 --port");
    };
    let Some(out) = opt_string(args, "out") else {
        return error_exit("invalid_input", "缺少 --out <输出文件>");
    };
    let lun: u32 = match lun_or_err(args) { Ok(v) => v, Err(code) => return code };

    // 两种给范围的方式：字节（--offset/--length）或扇区（--sectors）。
    let (offset_bytes, sector_count) = if let Some(sectors) = opt::<u64>(args, "sectors") {
        let Some(offset) = parse_offset(args, "offset") else {
            return error_exit("invalid_input", "缺少 --offset（可与 --sectors 搭配）");
        };
        (offset, Some(sectors))
    } else {
        let Some(offset) = parse_offset(args, "offset") else {
            return error_exit("invalid_input", "缺少 --offset <字节偏移，支持 0x 前缀>");
        };
        let Some(length) = parse_offset(args, "length") else {
            return error_exit("invalid_input", "缺少 --length <字节数> 或 --sectors <扇区数>");
        };
        if length == 0 {
            return error_exit("invalid_input", "--length 不能为 0");
        }
        (offset, None)
    };

    let run = || -> Result<i32, i32> {
        let (mut conn, sector_size, lun0_bytes) = open_edl(&port, args)?;
        let sector = sector_size as u64;
        if offset_bytes % sector != 0 {
            return Err(error_exit(
                "invalid_input",
                format!("--offset {offset_bytes} 不是扇区大小 {sector} 的整数倍"),
            ));
        }
        let start_sector = offset_bytes / sector;
        let sectors = match sector_count {
            Some(count) => {
                if count == 0 {
                    return Err(error_exit("invalid_input", "--sectors 不能为 0"));
                }
                count
            }
            None => {
                let length = parse_offset(args, "length").unwrap_or(0);
                length.div_ceil(sector)
            }
        };

        if let Some(limit) = lun0_bytes {
            if lun == 0 {
                let end = start_sector.saturating_add(sectors).saturating_mul(sector);
                if end > limit {
                    return Err(error_exit(
                        "invalid_input",
                        format!(
                            "读取范围越过 LUN0 容量：结束于 {end} 字节，容量 {limit} 字节"
                        ),
                    ));
                }
            }
        }

        emit("log", serde_json::json!({
            "message": format!("物理回读：LUN {lun} 扇区 {start_sector} 起 {sectors} 个（{}），偏移 0x{offset_bytes:X}",
                human_bytes(sectors * sector)),
        }));

        if let Some(parent) = Path::new(&out).parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| error_exit("io", format!("创建输出目录 {} 失败：{e}", parent.display())))?;
            }
        }
        let mut fh = firehose_for(&mut conn);
        resume_vip_if_requested(&mut fh, args)?;
        let bytes = read_to_partition_file(
            &mut fh,
            start_sector,
            sectors,
            lun,
            sector_size,
            "raw",
            &out,
            Path::new(&out),
        )
        .map_err(|e| error_exit("read", format!("物理回读失败：{e}")))?;

        emit("result", serde_json::json!({
            "out": out,
            "bytes": bytes,
            "lun": lun,
            "start_sector": start_sector,
            "sectors": sectors,
            "offset": offset_bytes,
        }));
        Ok(0)
    };
    run().unwrap_or_else(|code| code)
}

/// `edl wo`：按**物理偏移**写入（GPT 全丢时靠它把分区镜像写回原地址）。
///
/// ```text
/// kunclient-cli edl wo --port COM3 --offset 0x400000 --file boot.img --yes
/// ```
///
/// 危险：绕过 GPT，直接落到裸地址。必须 `--yes`。
fn edl_raw_write(args: &[String]) -> i32 {
    let Some(port) = opt_string(args, "port") else {
        return error_exit("invalid_input", "缺少 --port");
    };
    let Some(file) = opt_string(args, "file") else {
        return error_exit("invalid_input", "缺少 --file <要写入的镜像>");
    };
    let Some(offset) = parse_offset(args, "offset") else {
        return error_exit("invalid_input", "缺少 --offset <字节偏移，支持 0x 前缀>");
    };
    let lun: u32 = match lun_or_err(args) { Ok(v) => v, Err(code) => return code };

    let meta = match std::fs::metadata(&file) {
        Ok(m) => m,
        Err(e) => return error_exit("io", format!("打不开 {file}：{e}")),
    };
    if meta.len() == 0 {
        return error_exit("invalid_input", format!("{file} 是空文件"));
    }

    if let Some(code) = require_yes(
        args,
        "按物理偏移写盘",
        &format!(
            "绕过 GPT 直接把 {} 字节写到 LUN {lun} 偏移 0x{offset:X}；写错地址会覆盖无关分区",
            meta.len()
        ),
    ) {
        return code;
    }

    let run = || -> Result<i32, i32> {
        let (mut conn, sector_size, lun0_bytes) = open_edl(&port, args)?;
        let sector = sector_size as u64;
        if offset % sector != 0 {
            return Err(error_exit(
                "invalid_input",
                format!("--offset {offset} 不是扇区大小 {sector} 的整数倍"),
            ));
        }
        let start_sector = offset / sector;
        let image_bytes = meta.len();
        let sectors = image_bytes.div_ceil(sector);
        let padded = sectors * sector;

        if let Some(limit) = lun0_bytes {
            if lun == 0 && start_sector.saturating_add(sectors).saturating_mul(sector) > limit {
                return Err(error_exit(
                    "invalid_input",
                    format!("写入范围越过 LUN0 容量 {limit} 字节"),
                ));
            }
        }

        emit("log", serde_json::json!({
            "message": format!("物理写入：LUN {lun} 扇区 {start_sector} 起 {sectors} 个（{}），偏移 0x{offset:X}",
                human_bytes(image_bytes)),
        }));
        if padded != image_bytes {
            emit("log", serde_json::json!({
                "message": format!("镜像不是扇区整数倍，末尾补 {} 字节零", padded - image_bytes),
            }));
        }

        // 读进内存再补齐到整扇区：program 按 sectors 传输，长度必须对齐。
        let mut data = std::fs::read(&file)
            .map_err(|e| error_exit("io", format!("读取 {file} 失败：{e}")))?;
        data.resize(padded as usize, 0);

        let mut fh = firehose_for(&mut conn);
        resume_vip_if_requested(&mut fh, args)?;
        let mut cursor = std::io::Cursor::new(&data);
        fh.program(
            &mut cursor,
            padded,
            start_sector,
            sectors,
            lun,
            sector_size,
            "raw",
            &file,
        )
        .map_err(|e| error_exit("write", format!("物理写入失败：{e}")))?;

        // 写完回读前 4 KiB 比对，确认真的落盘了（物理写没有 GPT 兜底，必须自证）。
        let verify_len = padded.min(4096);
        let verify_sectors = verify_len.div_ceil(sector);
        match fh.read_to_byte_array(start_sector, verify_sectors, lun, sector_size, "verify", "verify.bin") {
            Ok(readback) => {
                let head = &data[..verify_len as usize];
                if readback.len() >= head.len() && &readback[..head.len()] == head {
                    emit("log", serde_json::json!({ "message": "回读校验通过（前 4 KiB 一致）" }));
                } else {
                    emit("log", serde_json::json!({
                        "message": "警告：回读前 4 KiB 与写入内容不一致，请勿重启设备，先排查",
                    }));
                    emit("result", serde_json::json!({
                        "verified": false,
                        "lun": lun,
                        "start_sector": start_sector,
                        "sectors": sectors,
                    }));
                    // 契约只有 0 / 2 / 64：失败必须走 error 事件 + 退出码 2。
                    return Err(error_exit(
                        "verify",
                        "回读校验失败：前 4 KiB 与写入内容不一致，请勿重启设备，先排查",
                    ));
                }
            }
            Err(e) => {
                // 回读都做不了就不能声称 verified=true。
                emit("result", serde_json::json!({
                    "verified": false,
                    "lun": lun,
                    "start_sector": start_sector,
                    "sectors": sectors,
                }));
                return Err(error_exit(
                    "verify",
                    format!("回读校验失败（读取失败：{e}）；写入已下发但无法确认是否落盘"),
                ));
            }
        }

        emit("result", serde_json::json!({
            "verified": true,
            "file": file,
            "bytes": image_bytes,
            "lun": lun,
            "start_sector": start_sector,
            "sectors": sectors,
        }));
        Ok(0)
    };
    run().unwrap_or_else(|code| code)
}

/// `edl e`：按物理偏移擦除一段扇区（GPT 丢了、不知道分区名时用）。
fn edl_raw_erase(args: &[String]) -> i32 {
    let Some(port) = opt_string(args, "port") else {
        return error_exit("invalid_input", "缺少 --port");
    };
    let Some(offset) = parse_offset(args, "offset") else {
        return error_exit("invalid_input", "缺少 --offset <字节偏移，支持 0x 前缀>");
    };
    let Some(sectors) = opt::<u64>(args, "sectors") else {
        return error_exit("invalid_input", "缺少 --sectors <扇区数>");
    };
    if sectors == 0 {
        return error_exit("invalid_input", "--sectors 不能为 0");
    }
    let lun: u32 = match lun_or_err(args) { Ok(v) => v, Err(code) => return code };

    if let Some(code) = require_yes(
        args,
        "按物理偏移擦除",
        &format!("把 LUN {lun} 偏移 0x{offset:X} 起 {sectors} 个扇区的数据擦成零"),
    ) {
        return code;
    }

    let run = || -> Result<i32, i32> {
        let (mut conn, sector_size, _) = open_edl(&port, args)?;
        let sector = sector_size as u64;
        if offset % sector != 0 {
            return Err(error_exit(
                "invalid_input",
                format!("--offset {offset} 不是扇区大小 {sector} 的整数倍"),
            ));
        }
        let start_sector = offset / sector;
        emit("log", serde_json::json!({
            "message": format!("物理擦除：LUN {lun} 扇区 {start_sector} 起 {sectors} 个（{}）",
                human_bytes(sectors * sector)),
        }));
        let mut fh = firehose_for(&mut conn);
        resume_vip_if_requested(&mut fh, args)?;
        fh.erase(start_sector, sectors, lun, sector_size, "raw", "raw.bin")
            .map_err(|e| error_exit("erase", format!("物理擦除失败：{e}")))?;
        emit("result", serde_json::json!({
            "lun": lun,
            "start_sector": start_sector,
            "sectors": sectors,
        }));
        Ok(0)
    };
    run().unwrap_or_else(|code| code)
}

/// 备份文件用的时间戳 `YYYYMMDD-HHMMSS`（本地时区）。
///
/// 不引 chrono：CLI 只用到「能排序、不撞名」这一个需求，
/// 用 SystemTime + 手写换算，少一个依赖。
fn local_stamp() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0) as i64;
    // 东八区的偏移（本工具面向国内用户；跨时区最多差几小时，不影响「不撞名」）
    const OFFSET: i64 = 8 * 3600;
    let local = secs + OFFSET;
    let days = local / 86400;
    let rem = local % 86400;
    let (hour, minute, second) = (rem / 3600, (rem % 3600) / 60, rem % 60);

    // 从 1970-01-01 推年月日（格里高利历）
    let mut year = 1970i64;
    let mut day_of_year = days;
    loop {
        let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
        let days_in_year = if leap { 366 } else { 365 };
        if day_of_year < days_in_year {
            break;
        }
        day_of_year -= days_in_year;
        year += 1;
    }
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let months = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let mut month = 1;
    let mut day = day_of_year + 1;
    for days_in_month in months {
        if day <= days_in_month {
            break;
        }
        day -= days_in_month;
        month += 1;
    }
    format!("{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}")
}

/// 与 C++ `formatBytes` 同口径的人类可读大小。
fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.2} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod regression_tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn read_gpt_reads_lun0_to_5_and_probes_6_7_on_demand() {
        // 🔴 2026-12-13 用户要求：自动读 LUN0-5，**有 6/7 自动读取**。
        //    基础范围只到 5；6/7 在运行时探测（见 edl_read_gpt 的扩展段）。
        assert_eq!(read_gpt_options(&args(&["--port", "COM1"])), ((0..=5).collect::<Vec<_>>(), 4096));
        assert_eq!(read_gpt_options(&args(&["--storage", "emmc"])), ((0..=5).collect::<Vec<_>>(), 512));
        // 显式 --lun 仍只读那一个（脚本兼容）
        assert_eq!(read_gpt_options(&args(&["--lun", "3", "--storage", "emmc"])), (vec![3], 512));
        assert_eq!(read_gpt_options(&args(&["--storage", "emmc", "--sector-size", "4096"])), ((0..=5).collect::<Vec<_>>(), 4096));
        // --all-luns 也从 0-5 起，6/7 靠探测
        assert_eq!(read_gpt_options(&args(&["--all-luns"])), ((0..=5).collect::<Vec<_>>(), 4096));
    }

    #[test]
    fn partition_lun_summary_matches_user_wording() {
        // 用户要求：读到就说「分区 LUN0-6」，没读到就说「分区无数据」
        let all: Vec<(u32, u32)> = (0..=6).map(|l| (l, 10)).collect();
        assert_eq!(summarize_partition_luns(&all), "分区 LUN0-6：共 70 个分区");
        assert_eq!(summarize_partition_luns(&[(0, 0), (1, 0)]), "分区无数据");
        assert_eq!(summarize_partition_luns(&[]), "分区无数据");
        // 单个 LUN 不能写成 LUN0-0
        assert_eq!(summarize_partition_luns(&[(0, 42)]), "分区 LUN0：共 42 个分区");
        // 不连续 LUN 逐个列出
        assert_eq!(
            summarize_partition_luns(&[(0, 5), (2, 7)]),
            "分区 LUN0,2：共 12 个分区"
        );
    }

    /// F2/F3：不给 --lun 时必须扫全部 UFS LUN（devinfo/modem 常不在 LUN0）。
    #[test]
    fn target_luns_scans_all_ufs_by_default_and_honors_override() {
        assert_eq!(target_luns(&args(&[])), vec![0, 1, 2, 3, 4, 5]);
        assert_eq!(target_luns(&args(&["--lun", "4"])), vec![4]);
        assert_eq!(target_luns(&args(&["--storage", "emmc"])), vec![0]);
        assert_eq!(target_luns(&args(&["--storage", "emmc", "--lun", "2"])), vec![2]);
    }

    /// F1：读分片上限必须严格小于串口 4 MiB 填充预算。
    #[test]
    fn raw_read_chunk_cap_below_serial_budget() {
        assert_eq!(kun_edl::firehose::READ_CHUNK_CAP, 1024 * 1024);
        assert!(kun_edl::firehose::READ_CHUNK_CAP < 4 * 1024 * 1024);
    }

    /// 高通功能 EDL 重启：缺目标 / 未知目标 / 缺 --yes 都必须在开串口前被拦下。
    #[test]
    fn reboot_to_validates_before_touching_device() {
        assert_eq!(edl_reboot_to(&args(&["--port", "COM99"])), 2);
        assert_eq!(edl_reboot_to(&args(&["--port", "COM99", "--target", "bogus", "--yes"])), 2);
        assert_eq!(edl_reboot_to(&args(&["--port", "COM99", "--target", "recovery"])), 64);
    }

    /// 小米 FDL 流程的解析层（C++ grepVar / extractBlob / tryParseBytes 对应实现）。
    #[test]
    fn fdl_parses_getvar_and_sig_formats() {
        let out = "(bootloader) unlocked: no\n(bootloader) token: AABBCCDDEEFF0011\nOKAY [ 0.001s]";
        assert_eq!(fdl_grep_var(out, "token"), "AABBCCDDEEFF0011");
        assert_eq!(fdl_grep_var(out, "unlocked"), "no");
        assert_eq!(fdl_extract_blob("(bootloader) token: AABBCCDDEEFF0011"), "AABBCCDDEEFF0011");
        assert_eq!(fdl_extract_blob("(bootloader) blob: DEADBEEF"), "DEADBEEF");
        assert_eq!(fdl_parse_bytes("AA BB:CC-DD"), Some(vec![0xAA, 0xBB, 0xCC, 0xDD]));
        assert_eq!(fdl_parse_bytes("0xAABB"), Some(vec![0xAA, 0xBB]));
        assert_eq!(fdl_parse_bytes("AQID"), Some(vec![1, 2, 3])); // base64
        assert_eq!(fdl_parse_bytes("not-base64!"), None);
    }

    /// 端口刚释放/驱动刚枚举时的瞬时占用：前几次失败必须继续重试。
    #[test]
    fn retry_open_port_retries_until_success() {
        let mut attempts = 0;
        let result = retry_open_port_with("COM_TEST", 5, 0, |_| {
            attempts += 1;
            if attempts < 3 {
                Err(kun_core::Error::transport("请求的资源在使用中。"))
            } else {
                Ok(())
            }
        });
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(attempts, 3);
    }

    /// 持续占用时按预算收尾，不能无限重试。
    #[test]
    fn retry_open_port_stops_after_budget() {
        let mut attempts = 0;
        let result = retry_open_port_with("COM_TEST", 3, 0, |_| {
            attempts += 1;
            Err(kun_core::Error::transport("拒绝访问。"))
        });
        assert!(result.is_err());
        assert_eq!(attempts, 3);
        assert!(result.unwrap_err().to_string().contains("拒绝访问"));
    }

    /// 端口不存在是永久错误，不能当成「驱动刚枚举」白白重试几秒。
    #[test]
    fn retry_open_port_does_not_retry_permanent_failure() {
        let mut attempts = 0;
        let result = retry_open_port_with("COM99", 5, 0, |_| {
            attempts += 1;
            Err(kun_core::Error::transport("系统找不到指定的文件。"))
        });
        assert!(result.is_err());
        assert_eq!(attempts, 1);
    }

    /// 「资源在使用中」这类错误要补可操作提示；普通错误不要乱加。
    #[test]
    fn port_open_failure_message_adds_busy_hint() {
        let busy = port_open_failure_message(kun_core::Error::transport(
            "打开 COM3 失败：请求的资源在使用中。",
        ));
        assert!(busy.contains("端口可能被其他程序占用"), "{busy}");
        let missing = port_open_failure_message(kun_core::Error::transport(
            "打开 COM99 失败：系统找不到指定的文件。",
        ));
        assert!(!missing.contains("端口可能被其他程序占用"), "{missing}");
    }

    /// 引导完成后的 device 快照必须带齐信息网格四格：
    /// VIP 模式跳过 Sahara 身份查询，芯片 / CPUID / 储存空间全靠 configure 观测到的字段补齐。
    #[test]
    fn device_snapshot_fills_vip_fields_from_firehose_observation() {
        let identity = kun_core::DeviceInfo::default();
        let observed = kun_core::DeviceInfo {
            model: "SM8650 (Snapdragon 8 Gen 3)".into(),
            serial: "a1b2c3d4".into(),
            storage: "UFS".into(),
            storage_vendor: "SAMSUNG".into(),
            storage_product: "KLUFG8RHHD".into(),
            storage_bytes: 256 * 1024 * 1024 * 1024,
            ..Default::default()
        };
        let snapshot = device_snapshot_json(&identity, &observed, Some(250 * 1024 * 1024 * 1024));
        assert_eq!(snapshot["model"], "SM8650 (Snapdragon 8 Gen 3)");
        assert_eq!(snapshot["chipSerial"], "a1b2c3d4");
        assert_eq!(snapshot["storageVendor"], "SAMSUNG");
        assert_eq!(snapshot["storageProduct"], "KLUFG8RHHD");
        assert_eq!(snapshot["lun0Bytes"], 250u64 * 1024 * 1024 * 1024);
        assert_eq!(snapshot["storageBytes"], 250u64 * 1024 * 1024 * 1024);
    }

    /// Sahara 身份与 configure 观测合并：身份字段不被空观测覆盖，观测能补身份缺项。
    #[test]
    fn device_snapshot_merges_sahara_identity_and_observation() {
        let mut identity = kun_core::DeviceInfo {
            brand: "Xiaomi".into(),
            serial: "11223344".into(),
            msm_id: "000008b0".into(),
            model: "SM8550 (Snapdragon 8 Gen 2)".into(),
            ..Default::default()
        };
        let observed = kun_core::DeviceInfo {
            model: "SM8650 (Snapdragon 8 Gen 3)".into(),
            serial: "cafebabe".into(),
            storage_vendor: "MICRON".into(),
            ..Default::default()
        };
        merge_device_info(&mut identity, &observed);
        let snapshot = device_snapshot_json(&identity, &observed, None);
        assert_eq!(snapshot["brand"], "Xiaomi");
        assert_eq!(snapshot["msmId"], "000008b0");
        assert_eq!(snapshot["model"], "SM8650 (Snapdragon 8 Gen 3)");
        assert_eq!(snapshot["serial"], "11223344");
        assert_eq!(snapshot["chipSerial"], "cafebabe");
        assert_eq!(snapshot["storageVendor"], "MICRON");
        assert!(snapshot["lun0Bytes"].is_null());
    }

    /// 单镜像写入参数解析：`--image 分区=镜像` 可重复，重复分区/格式错要在碰设备前拒绝。
    #[test]
    fn flash_image_specs_parse_and_validate_duplicates() {
        let parsed = parse_image_jobs(&args(&[
            "--port", "COM3",
            "--image", r"boot_a=C:\imgs\boot.img",
            "--image", r"init_boot=images\init_boot.img",
        ]))
        .unwrap();
        assert_eq!(
            parsed,
            vec![
                ("boot_a".to_string(), r"C:\imgs\boot.img".to_string()),
                ("init_boot".to_string(), r"images\init_boot.img".to_string()),
            ]
        );
        assert!(parse_image_jobs(&args(&["--image", "boot"])).is_err());
        assert!(parse_image_jobs(&args(&["--image", "=boot.img"])).is_err());
        assert!(parse_image_jobs(&args(&["--image", "boot=a.img", "--image", "BOOT=b.img"])).is_err());
        // 缺 --yes 时必须在连接设备前以 64 退出
        assert_eq!(edl_flash(&args(&["--port", "COM99", "--image", "boot=boot.img"])), 64);
    }
}
