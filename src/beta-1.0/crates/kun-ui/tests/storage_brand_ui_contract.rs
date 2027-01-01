//! 「字库牌子」（MiUfsProbe 同口径）在 1.0.18 界面上的落地契约（2027-01-01）。
//!
//! 用户口径：「字库牌子我要完全一样」——不只是库层 `kun_edl::storage_brand` 和 CLI 的
//! `brandTitle` 字段，EDL 工作台的信息网格里必须真的有一格把 `brandTitle`（如「三星 Samsung」）
//! 显示出来，而且引导文件的选择要和 MiUfsProbe 同一套规则。
//!
//! 锁死四件事：
//!   1. `edl_job::parse_device_readout` 读 `brandTitle`，非空时优先作为「字库」格的值；
//!   2. `Workbench.slint` 的 EDL 信息网格里有「字库」InfoCell（绑 `DeviceBridge.storage-model`），
//!      且放在第二行（第一行 4 格已经吃满，再挤第 5 格会把品牌/容量都截断）；
//!   3. `edl_bridge::find_programmer` 在递归兜底之前先走
//!      `kun_edl::storage_brand::find_programmer_in_directory`（prog_firehose_lite → devprg → 其它）；
//!   4. CLI `edl chip-info` 的 result 仍输出 `brandTitle`（由 `storage_brand_title` 算出）。

use std::path::Path;

fn read(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取 {} 失败：{e}", path.display()))
}

#[test]
fn edl_readout_prefers_brand_title_for_storage_cell() {
    let job = read("src/edl_job.rs");
    assert!(job.contains("let brand_title = str_field(data, \"brandTitle\");"), "必须读 chip-info 的 brandTitle");
    assert!(
        job.contains("if !brand_title.is_empty() {\n        // 字库牌子结果"),
        "brandTitle 非空时必须优先作为 storage_model（「字库」格）"
    );
    // 单元测试覆盖：有 brandTitle / brandTitle 为空串退回 vendor + product
    assert!(job.contains("fn chip_info_brand_title_fills_storage_cell()"));
    assert!(job.contains("assert_eq!(readout.storage_model, \"三星 Samsung\");"));
}

#[test]
fn workbench_edl_grid_shows_storage_brand_cell() {
    let wb = read("ui/Workbench.slint");
    assert!(
        wb.contains("if root.mode == \"EDL\" : InfoCell { key: \"字库\"; value: DeviceBridge.storage-model; horizontal-stretch: 1; }"),
        "EDL 信息网格必须有「字库」格，且只绑 DeviceBridge.storage-model"
    );
    // 「字库」格放在第二行（用户名/角色/视窗 之后），第一行仍是 4 格
    let grid_start = wb.find("// 读数网格：标签在上、数值在下").expect("找不到读数网格");
    let grid = &wb[grid_start..];
    let first_row = grid.find("HorizontalLayout {").expect("找不到第一行");
    let second_row = first_row + "HorizontalLayout {".len()
        + grid[first_row + "HorizontalLayout {".len()..].find("HorizontalLayout {").expect("找不到第二行");
    let cell_pos = grid.find("key: \"字库\"").expect("找不到字库格");
    assert!(cell_pos > second_row, "「字库」格应在第二行 HorizontalLayout 里");
    assert!(!grid[first_row..second_row].contains("key: \"字库\""), "第一行保持 4 格，不能再加字库格");
}

#[test]
fn programmer_discovery_follows_miufsprobe_rules() {
    let bridge = read("src/edl_bridge.rs");
    let xml_pos = bridge.find("is_programmer_xml(path)").expect("先扫多镜像 XML 清单");
    let miu = bridge.find("kun_edl::storage_brand::find_programmer_in_directory(dir)").expect("必须调用 MiUfsProbe 同口径挑选");
    let fallback = bridge.find("let mut fallback = None;").expect("通用兜底仍在");
    assert!(xml_pos < miu && miu < fallback, "顺序：多镜像 XML → MiUfsProbe ProgrammerPattern → 通用兜底");
}

#[test]
fn cli_chip_info_still_emits_brand_title() {
    let cli = read("../kun-cli/src/main.rs");
    assert!(cli.contains("let brand = kun_edl::storage_brand::parse_storage_brand(&fh.observed_text());"));
    assert!(cli.contains("let brand_title = kun_edl::storage_brand::storage_brand_title(&brand);"));
    assert!(cli.contains("\"brandTitle\": brand_title,"), "chip-info result 必须带 brandTitle");
    let edl = read("../kun-edl/src/storage_brand.rs");
    assert!(edl.contains("pub fn parse_storage_brand("));
    assert!(edl.contains("pub fn storage_brand_title("));
    assert!(edl.contains("pub fn find_programmer_in_directory("));
}
