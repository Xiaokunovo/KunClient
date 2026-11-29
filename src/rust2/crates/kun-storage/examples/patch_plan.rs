//! 一次性校验：对真实固件目录里的 patch*.xml 跑一遍规划器，打印应用/跳过统计。
//! 用法：cargo run -p kun-storage --example patch_plan -- <固件目录> [LUN 容量...]

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(dir) = args.first() else {
        eprintln!("用法：patch_plan <固件目录> [lun=容量 ...]");
        std::process::exit(64);
    };
    let mut capacities: std::collections::BTreeMap<u32, u64> = std::collections::BTreeMap::new();
    for spec in &args[1..] {
        if let Some((lun, cap)) = spec.split_once('=') {
            if let (Ok(l), Ok(c)) = (lun.parse::<u32>(), cap.parse::<u64>()) {
                capacities.insert(l, c);
            }
        }
    }

    let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(dir)
        .expect("读目录失败")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(|n| {
                    let n = n.to_ascii_lowercase();
                    n.starts_with("patch") && n.ends_with(".xml")
                })
                .unwrap_or(false)
        })
        .collect();
    files.sort();

    let mut total_ops = 0usize;
    let mut total_crc = 0usize;
    let mut total_skipped = 0usize;
    for path in &files {
        let bytes = std::fs::read(path).expect("读文件失败");
        let elements = kun_core::scan_start_elements(&bytes).expect("XML 解析失败");
        let (ops, skipped) =
            kun_storage::patch::plan_patch_ops(&elements, |lun| capacities.get(&lun).copied());
        let crc = ops
            .iter()
            .filter(|o| matches!(o.value, kun_storage::patch::PatchOpValue::Crc32 { .. }))
            .count();
        let name = path.file_name().unwrap().to_string_lossy();
        println!("{name}: 应用 {} 条（CRC32 {} 条），跳过 {} 条", ops.len(), crc, skipped.len());
        for reason in &skipped {
            println!("    跳过 {reason}");
        }
        total_ops += ops.len();
        total_crc += crc;
        total_skipped += skipped.len();
    }
    println!(
        "合计：{} 个 patch 文件，应用 {} 条（CRC32 {} 条），跳过 {} 条",
        files.len(),
        total_ops,
        total_crc,
        total_skipped
    );
}
