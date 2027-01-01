//! MTK 读数回填（UI 侧）的契约测试。
//!
//! ## 背景
//!
//! `kun-mtk` 新增了存储层 / A/B 槽位 / 安全配置三个模块后，
//! CLI 多了 `gpt-parse` / `bootctrl` / `seccfg` / `rpmb` 四个只读命令。
//! 它们的结果要显示在**工作台的 MTK 模式**里 —— 不需要单独的 MTK 页
//! （用户反馈：工作台本来就有 MTK 模式切换，不用加新界面）。
//!
//! ## 这些测试守住什么
//!
//! 1. 工作台 MTK 模式有读数区；
//! 2. 四个只读解析命令都在菜单里，且回调接到 Rust；
//! 3. 解析是**按事件类型**筛的，不会把别的行当成 bootctrl；
//! 4. **解析失败不清空已有读数**（字段用 Option 包裹）；
//! 5. seccfg 的密钥哈希**不进 UI**（那是设备密钥材料）。

use std::path::Path;

fn read(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取 {} 失败：{e}", path.display()))
}

// ── 1. 工作台 MTK 模式有读数区 ────────────────────────────────────────────

/// MTK 模式下必须显示存储类型读数。
#[test]
fn workbench_mtk_mode_shows_storage_kind() {
    let wb = read("ui/Workbench.slint");
    assert!(
        wb.contains("MtkBridge"),
        "Workbench 必须读 MtkBridge"
    );
    assert!(
        wb.contains("MtkBridge.storage-kind"),
        "MTK 模式缺存储类型显示"
    );
}

/// A/B 槽位与安全配置的读数。
#[test]
fn workbench_mtk_mode_shows_slots_and_seccfg() {
    let wb = read("ui/Workbench.slint");
    assert!(
        wb.contains("MtkBridge.slot-count"),
        "MTK 模式缺槽位数量显示"
    );
    assert!(
        wb.contains("MtkBridge.active-slot"),
        "MTK 模式缺活跃槽位显示"
    );
    assert!(
        wb.contains("MtkBridge.seccfg-lock"),
        "MTK 模式缺锁状态显示"
    );
}

// ── 2. 菜单与命令接线 ──────────────────────────────────────────────────────

/// 四个只读解析命令都要在 MTK 菜单里。
#[test]
fn mtk_menu_has_all_reading_commands() {
    let wb = read("ui/Workbench.slint");
    for item in ["解析分区表（GPT）", "读取 A/B 槽位", "读取安全配置", "读取 RPMB"] {
        assert!(
            wb.contains(item),
            "MTK 菜单缺「{item}」"
        );
    }
}

/// 菜单项必须映射到 m: 命令。
#[test]
fn mtk_menu_commands_are_mapped() {
    let wb = read("ui/Workbench.slint");
    for cmd in ["m:mtk-gpt-parse", "m:mtk-bootctrl", "m:mtk-seccfg", "m:mtk-rpmb"] {
        assert!(
            wb.contains(cmd),
            "menu-command 缺 {cmd} 映射"
        );
    }
}

/// Rust 侧必须处理这四个命令并回填读数。
#[test]
fn rust_handles_mtk_reading_commands() {
    let src = read("src/main.rs");
    for branch in ["mtk-gpt-parse", "mtk-bootctrl", "mtk-seccfg", "mtk-rpmb"] {
        assert!(
            src.contains(&format!("\"{branch}\" =>")),
            "main.rs 缺 {branch} 处理分支"
        );
    }
    assert!(
        src.contains("fn run_mtk_parse"),
        "缺少 run_mtk_parse（跑命令 + 回填）"
    );
    // 回填必须在 run_mtk_parse 里调用
    let start = src.find("fn run_mtk_parse").expect("缺少 run_mtk_parse");
    let body: String = src[start..].chars().take(500).collect();
    assert!(
        body.contains("apply_mtk_readings"),
        "run_mtk_parse 必须调用 apply_mtk_readings"
    );
}

// ── 3. 解析按事件类型筛 ────────────────────────────────────────────────────

/// 解析必须按 `type` 字段筛选事件。
#[test]
fn readings_are_selected_by_event_type() {
    let src = read("src/mtk_readings.rs");
    assert!(
        src.contains("find_event"),
        "必须有按类型找事件的函数"
    );
    for kind in ["\"bootctrl\"", "\"seccfg\"", "\"gptParse\""] {
        assert!(src.contains(kind), "必须识别 {kind} 事件");
    }
}

// ── 4. 解析失败不清空读数 ─────────────────────────────────────────────────

/// 没有对应事件时，读数字段必须是 `None`（而不是默认值 0 / 空串）。
#[test]
fn absent_events_leave_readings_untouched() {
    let src = read("src/mtk_readings.rs");
    assert!(
        src.contains("Option<"),
        "读数字段必须是 Option —— 区分「没这个事件」与「值为 0」"
    );
}

/// 回填时必须逐字段判断「有没有」，不能整体覆盖。
#[test]
fn apply_is_field_by_field() {
    let src = read("src/main.rs");
    let start = src.find("fn apply_mtk_readings").expect("缺少 apply_mtk_readings");
    let body: String = src[start..].chars().take(3000).collect();
    let guarded = body.matches("if let Some").count();
    assert!(
        guarded >= 10,
        "回填必须逐字段用 if let Some 保护，实际只有 {guarded} 处"
    );
}

// ── 5. 敏感数据不进 UI ────────────────────────────────────────────────────

/// seccfg 的密钥哈希**不能**显示在界面上。
#[test]
fn seccfg_hash_never_reaches_ui() {
    let wb = read("ui/Workbench.slint");
    assert!(
        !wb.contains("encHash") && !wb.contains("enc-hash"),
        "工作台不能显示 seccfg 的哈希"
    );
    let src = read("src/mtk_readings.rs");
    assert!(
        !src.contains("\"encHash\""),
        "解析层不能读取 encHash 字段"
    );
}
