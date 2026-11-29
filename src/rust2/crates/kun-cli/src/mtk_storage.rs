//! CLI 的 `mtk` / `storage` 子命令：把已实现的协议/解析层暴露为 NDJSON。

use std::path::Path;

use serde_json::json;

use crate::{emit, emit_log, error_exit, has_flag, opt, opt_string};

pub fn run_mtk(args: &[String]) -> i32 {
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
            worker.set_log_fn(Box::new(|level, msg| emit_log(&format!("[mtk/{}] {}", level, msg))));
            match worker.open_and_boot(&port, "", "") {
                Ok(hw) => {
                    emit(
                        "mtkInfo",
                        json!({
                            "port": port,
                            "hwCode": format!("0x{:04X}", hw),
                            "channel": "COM (usbser)",
                        }),
                    );
                    0
                }
                Err(e) => error_exit("transport", e),
            }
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
            worker.set_log_fn(Box::new(|level, msg| emit_log(&format!("[mtk/{}] {}", level, msg))));
            worker.set_progress_fn(Box::new(|done, total| crate::emit_progress(done, total)));
            if let Err(e) = worker.open_and_boot(&port, &da, &preloader) {
                return error_exit("transport", e);
            }
            match worker.write_jobs(&jobs) {
                Ok(n) => {
                    let _ = worker.shutdown_device();
                    emit("mtkFlash", json!({ "port": port, "written": n, "jobs": jobs.len() }));
                    0
                }
                Err(e) => error_exit("flash", e),
            }
        }
        _ => {
            eprintln!("用法：kunclient-cli mtk scan | da --file <DA> | info --port <COMx> | flash --port <COMx> --da <DA> --jobs <jobs.json> [--preloader <file>] --yes");
            64
        }
    }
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
        Some("payload") => {
            let Some(path) = opt_string(args, "file") else {
                return error_exit("usage", "--file <payload.bin> 必填");
            };
            match kun_storage::payload::inspect(&path) {
                Ok(info) => {
                    emit(
                        "payload",
                        json!({
                            "file": path,
                            "fileSize": info.file_size,
                            "dataOffset": info.data_offset,
                            "partitions": info.partitions.len(),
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
            let model = opt_string(args, "model").unwrap_or_default();
            let out = opt_string(args, "out").unwrap_or_default();
            if model.is_empty() || out.is_empty() {
                return error_exit("usage", "--model <机型代码> --out <输出文件> 必填");
            }
            let project = kun_storage::ocdt::try_get_project_id(&model).unwrap_or(0);
            let platform = kun_storage::ocdt::parse_platform(&model).unwrap_or(kun_storage::ocdt::OcdtPlatform::Qualcomm128Kb);
            let variant = kun_storage::ocdt::recommended_variant(&model);
            match kun_storage::ocdt::generate(platform, project, variant, Path::new(&out), Some(&model), None) {
                Ok(()) => {
                    emit("ocdt", json!({ "out": out, "model": model, "projectId": project, "platform": format!("{:?}", platform), "variant": format!("{:?}", variant) }));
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
            let sector_size: u32 = opt(args, "sector-size").unwrap_or(4096);
            let total_sectors: Option<u64> = opt(args, "total-sectors");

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
            64
        }
    }
}
