// 真实文件的端到端验证（不是 mock）：直接调用 kun-storage 的解析层。
use std::path::Path;

#[test]
fn boot_image_roundtrip_on_real_file() {
    // 造一个 v2 boot.img：512 页，kernel 里带 "Linux version"
    let page = 512usize;
    let kernel = b"Linux version 6.1.25-android14-11-g123456 (builder@x) #1 SMP PREEMPT";
    let ramdisk = b"RDLZ";
    let mut img = vec![0u8; page];
    img[..8].copy_from_slice(b"ANDROID!");
    img[8..12].copy_from_slice(&(kernel.len() as u32).to_le_bytes());
    img[16..20].copy_from_slice(&(ramdisk.len() as u32).to_le_bytes());
    img[36..40].copy_from_slice(&(page as u32).to_le_bytes());
    img[40..44].copy_from_slice(&2u32.to_le_bytes());
    img.extend_from_slice(kernel);
    while img.len() % page != 0 {
        img.push(0);
    }
    let ramdisk_at = img.len();
    img.extend_from_slice(ramdisk);
    while img.len() % page != 0 {
        img.push(0);
    }

    let dir = std::env::temp_dir().join(format!("kun-e2e-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("boot.img");
    std::fs::write(&path, &img).unwrap();

    let (parsed, data) = kun_storage::bootimg::parse_file(&path).expect("真实 boot.img 应能解析");
    assert_eq!(parsed.kernel.slice(&data), kernel, "kernel 段内容必须逐字节一致");
    assert_eq!(parsed.ramdisk.offset, ramdisk_at);
    assert_eq!(parsed.ramdisk.slice(&data), ramdisk);
    let ver = kun_storage::bootimg::kernel_version_string(parsed.kernel.slice(&data))
        .expect("应能读出内核版本");
    assert!(ver.starts_with("6.1.25-android14"), "实际读到：{ver}");

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn ofp_inspect_on_real_zip() {
    let dir = std::env::temp_dir().join(format!("kun-e2e-ofp-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let pkg = dir.join("real.ofp");

    // 用 zip crate 造一个真实的 OFP 结构
    {
        use std::io::Write;
        let file = std::fs::File::create(&pkg).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default();
        zip.start_file("boot.img", opts).unwrap();
        zip.write_all(b"boot-image-bytes").unwrap();
        zip.start_file("system.img", opts).unwrap();
        zip.write_all(b"system-image-bytes").unwrap();
        zip.start_file("payload_properties.txt", opts).unwrap();
        zip.write_all(b"post-build=PLQ110/OP5A.1\npost-build-incremental=A.12\n").unwrap();
        zip.finish().unwrap();
    }

    let info = kun_storage::oppackage::inspect(&pkg).expect("真实 ofp 应能解析");
    assert_eq!(info.kind, kun_storage::oppackage::PackageKind::Zip);
    assert_eq!(info.images().count(), 2);
    assert_eq!(info.device, "PLQ110");
    assert_eq!(info.version, "A.12");

    let out = dir.join("out");
    let (ok, failed) = kun_storage::oppackage::extract_all_images(&pkg, &out);
    assert_eq!(ok.len(), 2, "两个镜像都要解出来");
    assert!(failed.is_empty());
    assert_eq!(std::fs::read(out.join("boot.img")).unwrap(), b"boot-image-bytes");

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn sensitive_partition_rules_on_real_files() {
    use kun_storage::senspart;

    assert!(senspart::is_sensitive("persist"));
    assert!(senspart::is_sensitive("modem_a"));

    // 长度校验：敏感分区必须整分区
    assert!(senspart::validate_write("persist", 100, 4096, true).is_err());
    assert!(senspart::validate_write("persist", 4096, 4096, true).is_ok());

    // 回读比对
    let original = vec![0xABu8; 512];
    let same = original.clone();
    assert!(senspart::verify(&original, &same).is_ok());

    let mut corrupted = original.clone();
    corrupted[100] = 0x00;
    assert!(!senspart::verify(&original, &corrupted).is_ok());

    // 备份不覆盖
    let dir = std::env::temp_dir().join(format!("kun-e2e-sens-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let first = senspart::unique_backup_path(&dir, "persist", "20260101-120000");
    std::fs::write(&first, b"backup").unwrap();
    let second = senspart::unique_backup_path(&dir, "persist", "20260101-120000");
    assert_ne!(first, second);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn mtk_scatter_parses_real_text() {
    let dir = std::env::temp_dir().join(format!("kun-e2e-scatter-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let scatter = dir.join("scatter.txt");
    std::fs::write(
        &scatter,
        "- platform: MT6768\n\
         - storage: EMMC\n\
         \n\
         - partition_index: SYS0\n\
           partition_name: PRELOADER\n\
           file_name: preloader_k62v1_64_bsp.bin\n\
           is_download: true\n\
           type: SV5_BL_BIN\n\
           linear_start_addr: 0x0\n\
           physical_start_addr: 0x0\n\
           partition_size: 0x40000\n\
           region: EMMC_BOOT_1\n\
         \n\
         - partition_index: SYS1\n\
           partition_name: boot\n\
           file_name: boot.img\n\
           is_download: true\n\
           type: NORMAL_ROM\n\
           linear_start_addr: 0x0\n\
           physical_start_addr: 0x100000\n\
           partition_size: 0x2000000\n\
           region: EMMC_USER\n",
    )
    .unwrap();

    let info = kun_mtk::scatter::parse_file(&scatter);
    assert!(info.valid, "scatter 应解析成功：{}", info.error_message);
    assert_eq!(info.chip_name, "MT6768");
    assert_eq!(info.partitions.len(), 2, "应有 2 个分区");

    let boot = info.partitions.iter().find(|p| p.name == "boot").expect("应有 boot");
    assert_eq!(boot.start_address, 0x100000);
    assert_eq!(boot.size, 0x2000000);
    assert_eq!(boot.region, "EMMC_USER");

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn sparse_expands_to_exact_raw_on_real_file() {
    let dir = std::env::temp_dir().join(format!("kun-e2e-sparse-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("real.sparse");
    let dst = dir.join("real.raw");

    // 造 4 块：RAW(2) + FILL(1) + DONT_CARE(1)
    let block = 4096usize;
    let raw_payload: Vec<u8> = (0..2 * block).map(|i| (i % 253) as u8).collect();
    let mut img = Vec::new();
    img.extend_from_slice(&0xED26FF3Au32.to_le_bytes());
    img.extend_from_slice(&1u16.to_le_bytes());
    img.extend_from_slice(&0u16.to_le_bytes());
    img.extend_from_slice(&28u16.to_le_bytes());
    img.extend_from_slice(&12u16.to_le_bytes());
    img.extend_from_slice(&(block as u32).to_le_bytes());
    img.extend_from_slice(&4u32.to_le_bytes());
    img.extend_from_slice(&3u32.to_le_bytes());
    img.extend_from_slice(&0u32.to_le_bytes());
    // RAW ×2
    img.extend_from_slice(&0xCAC1u16.to_le_bytes());
    img.extend_from_slice(&0u16.to_le_bytes());
    img.extend_from_slice(&2u32.to_le_bytes());
    img.extend_from_slice(&(12u32 + raw_payload.len() as u32).to_le_bytes());
    img.extend_from_slice(&raw_payload);
    // FILL 0xDEADBEEF ×1
    img.extend_from_slice(&0xCAC2u16.to_le_bytes());
    img.extend_from_slice(&0u16.to_le_bytes());
    img.extend_from_slice(&1u32.to_le_bytes());
    img.extend_from_slice(&16u32.to_le_bytes());
    img.extend_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
    // DONT_CARE ×1
    img.extend_from_slice(&0xCAC3u16.to_le_bytes());
    img.extend_from_slice(&0u16.to_le_bytes());
    img.extend_from_slice(&1u32.to_le_bytes());
    img.extend_from_slice(&12u32.to_le_bytes());
    std::fs::write(&src, &img).unwrap();

    let written = kun_storage::sparse::expand_to_file(&src, &dst).expect("展开应成功");
    assert_eq!(written, 4 * block as u64);

    let out = std::fs::read(&dst).unwrap();
    assert_eq!(out.len(), 4 * block);
    assert_eq!(&out[..2 * block], &raw_payload[..], "RAW 段必须逐字节一致");
    for chunk in out[2 * block..3 * block].chunks(4) {
        assert_eq!(chunk, &0xDEAD_BEEFu32.to_le_bytes(), "FILL 段应铺满填充值");
    }
    assert!(out[3 * block..].iter().all(|&b| b == 0), "DONT_CARE 段应全零");

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn gpt_rebuild_from_scatter_roundtrips() {
    let dir = std::env::temp_dir().join(format!("kun-e2e-gptbuild-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    // 三个分区，4096 扇区，从 LBA 8 开始（给 GPT 头+表留位）
    let entries = vec![
        ("boot_a".to_string(), 4096u64 * 8, 4096u64 * 64),
        ("system_a".to_string(), 4096u64 * 72, 4096u64 * 1024),
        ("userdata".to_string(), 4096u64 * 1096, 4096u64 * 512),
    ];
    let options = kun_storage::gptbuild::GptBuildOptions {
        sector_size: 4096,
        total_sectors: 2048,
        ..Default::default()
    };
    let image = kun_storage::gptbuild::build_from_layout(&entries, &options)
        .expect("从 scatter 布局构建 GPT 应成功");
    assert_eq!(image.partitions.len(), 3);

    // 用**自己的 GPT 解析器**读回，确认三方自洽
    let parsed = kun_storage::gpt::parse_gpt(&image.primary, 4096, 0)
        .expect("生成的 GPT 应能被自己的解析器读出");
    assert_eq!(parsed.len(), 3);
    let names: Vec<&str> = parsed.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, vec!["boot_a", "system_a", "userdata"]);
    assert_eq!(parsed[0].first_lba, 8);
    assert_eq!(parsed[0].last_lba, 71);
    assert_eq!(parsed[1].first_lba, 72);
    assert_eq!(parsed[2].last_lba, 1607);

    // CRC 自校验（主表 + 备份表都要过）
    assert_eq!(
        kun_storage::gptbuild::verify_image(&image.primary, 4096, 4096, 0).unwrap(),
        128
    );
    // 备份镜像 = 表在前、头在后；头的偏移 = 表占用的扇区数 × 扇区大小
    let table_sectors = options.table_sectors() as usize;
    assert_eq!(
        kun_storage::gptbuild::verify_image(
            &image.backup,
            4096,
            table_sectors * 4096,
            image.backup_start_lba
        )
        .unwrap(),
        128
    );

    // 同样的输入必须得到同样的字节（确定性 GUID）
    let again = kun_storage::gptbuild::build_from_layout(&entries, &options).unwrap();
    assert_eq!(image.primary, again.primary, "重复构建应逐字节相同");

    std::fs::remove_dir_all(&dir).ok();
}

