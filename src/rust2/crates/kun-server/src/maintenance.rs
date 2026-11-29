//! 数据库自动整理（2026-11）。
//!
//! 背景：账号现在**注销即真删**，但 SQLite 删行只是把页标成空闲 —— 文件不会变小，
//! 长期运行后库里会积累大量「已删但还占地方」的页，外加过期的验证码、过期的 IP 封禁、
//! 指向已不存在账号的孤儿日志。这些都不会自己消失。
//!
//! 本模块做三件事：
//!   1. **清数据**：过期验证码 / 过期 IP 封禁 / 孤儿登录与使用日志 / 超期环境上报与封禁记录；
//!   2. **回收空间**：`VACUUM` 重建库文件，把删除后留下的空闲页真正还给磁盘；
//!   3. **维护统计**：`PRAGMA optimize` 更新查询计划统计，`ANALYZE` 供慢查询排查。
//!
//! 触发方式：
//!   - 启动后延迟一小会儿跑一次（错开启动高峰）；
//!   - 之后每 `maintenance_interval_hours` 小时跑一次（默认 24）；
//!   - 管理员可在控制台手动触发（`POST /api/v2/admin/maintenance/run`）。
//!
//! 全部步骤都是**幂等**的：跑一次和跑十次结果一样，失败只记录不中断进程。
//! `auto_maintenance_enabled=0` 可整体关闭自动执行（手动触发仍然可用）。

use std::sync::Arc;

use serde_json::{json, Value};

use crate::db::get_setting;
use crate::state::AppState;

/// 各类数据的保留天数（读设置，带下限保护）
fn retention_days(state: &AppState, key: &str, default: i64) -> i64 {
    get_setting(&state.db, key, &default.to_string())
        .trim()
        .parse::<i64>()
        .unwrap_or(default)
        .max(1)
}

pub fn auto_enabled(state: &AppState) -> bool {
    get_setting(&state.db, "auto_maintenance_enabled", "1") == "1"
}

pub fn interval_hours(state: &AppState) -> i64 {
    get_setting(&state.db, "maintenance_interval_hours", "24")
        .trim()
        .parse::<i64>()
        .unwrap_or(24)
        .clamp(1, 24 * 30)
}

/// 库文件体积（字节；u64 → i64 便于进 JSON）
fn file_bytes(path: &std::path::Path) -> i64 {
    std::fs::metadata(path).map(|m| m.len() as i64).unwrap_or(0)
}

/// 库文件路径：以实际打开的库为准（内存库时回落到配置值，仅用于展示）
fn db_path_of(state: &AppState) -> std::path::PathBuf {
    state
        .db
        .path()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| state.config.db_file())
}

/// 库文件体积相关读数（字节）。用于控制台展示与「整理前后」对比。
pub fn db_stats(state: &AppState) -> Value {
    let path = db_path_of(state);
    let file_size = file_bytes(&path);
    let mut wal = path.clone().into_os_string();
    wal.push("-wal");
    let wal_size = file_bytes(std::path::Path::new(&wal));
    let page_size = pragma_i64(state, "page_size");
    let page_count = pragma_i64(state, "page_count");
    let free_pages = pragma_i64(state, "freelist_count");
    let auto_vacuum = pragma_i64(state, "auto_vacuum");
    json!({
        "path": path.to_string_lossy(),
        "fileBytes": file_size,
        "walBytes": wal_size,
        "pageSize": page_size,
        "pageCount": page_count,
        "freePages": free_pages,
        // 空闲页占的全部字节 ≈ 删除后没还回去的空间
        "freeBytes": free_pages.saturating_mul(page_size),
        // 0=关闭 1=FULL 2=INCREMENTAL
        "autoVacuum": auto_vacuum,
        "journalMode": pragma_text(state, "journal_mode"),
    })
}

fn pragma_i64(state: &AppState, name: &str) -> i64 {
    let conn = state.db.conn();
    conn.query_row(&format!("PRAGMA {}", name), [], |r| r.get::<_, i64>(0))
        .unwrap_or(0)
}

fn pragma_text(state: &AppState, name: &str) -> String {
    let conn = state.db.conn();
    conn.query_row(&format!("PRAGMA {}", name), [], |r| r.get::<_, String>(0))
        .unwrap_or_default()
}

/// 一次整理的结果（哪些表删了多少行、回收了多少字节）
#[derive(Default, Clone)]
pub struct SweepReport {
    pub expired_codes: i64,
    pub expired_ip_bans: i64,
    pub orphan_login_logs: i64,
    pub orphan_usage_logs: i64,
    pub stale_env_reports: i64,
    pub stale_env_bans: i64,
    pub stale_client_logs: i64,
    pub closed_orders: i64,
    pub bytes_before: i64,
    pub bytes_after: i64,
    pub vacuumed: bool,
    pub notes: Vec<String>,
}

impl SweepReport {
    pub fn to_json(&self) -> Value {
        json!({
            "expiredCodes": self.expired_codes,
            "expiredIpBans": self.expired_ip_bans,
            "orphanLoginLogs": self.orphan_login_logs,
            "orphanUsageLogs": self.orphan_usage_logs,
            "staleEnvReports": self.stale_env_reports,
            "staleEnvBans": self.stale_env_bans,
            "staleClientLogs": self.stale_client_logs,
            "closedOrders": self.closed_orders,
            "bytesBefore": self.bytes_before,
            "bytesAfter": self.bytes_after,
            "bytesFreed": (self.bytes_before - self.bytes_after).max(0),
            "vacuumed": self.vacuumed,
            "notes": self.notes,
        })
    }

    pub fn deleted_rows(&self) -> i64 {
        self.expired_codes
            + self.expired_ip_bans
            + self.orphan_login_logs
            + self.orphan_usage_logs
            + self.stale_env_reports
            + self.stale_env_bans
            + self.stale_client_logs
    }
}

/// 第 1 步：清数据（不回收空间，只删行）。
pub fn sweep_rows(state: &Arc<AppState>) -> SweepReport {
    let mut rep = SweepReport::default();

    // 过期验证码：表会一直被注册/登录/换绑/注销写，过期后毫无价值
    rep.expired_codes = state
        .db
        .run("DELETE FROM verification_codes WHERE datetime(expires_at) < datetime('now')", vec![])
        .unwrap_or(0) as i64;

    // 过期 IP 封禁：expire_at 为 NULL 的永久封禁**不能删**
    rep.expired_ip_bans = state
        .db
        .run(
            "DELETE FROM banned_ips WHERE expire_at IS NOT NULL AND expire_at <> '' AND datetime(expire_at) < datetime('now')",
            vec![],
        )
        .unwrap_or(0) as i64;

    // 孤儿日志：指向已不存在账号的行（真删账号后可能残留的历史数据）
    rep.orphan_login_logs = state
        .db
        .run(
            "DELETE FROM login_logs WHERE user_id IS NOT NULL AND user_id NOT IN (SELECT id FROM users)",
            vec![],
        )
        .unwrap_or(0) as i64;
    rep.orphan_usage_logs = state
        .db
        .run(
            "DELETE FROM usage_logs WHERE user_id IS NOT NULL AND user_id NOT IN (SELECT id FROM users)",
            vec![],
        )
        .unwrap_or(0) as i64;

    // 环境上报 / 自动封禁记录：按保留天数清（默认 90 天，够复盘也够小）
    let env_days = retention_days(state, "env_report_retention_days", 90);
    rep.stale_env_reports = state
        .db
        .run(
            "DELETE FROM env_reports WHERE datetime(created_at) < datetime('now', ?)",
            vec![format!("-{} days", env_days).into()],
        )
        .unwrap_or(0) as i64;
    rep.stale_env_bans = state
        .db
        .run(
            "DELETE FROM env_bans WHERE datetime(created_at) < datetime('now', ?)",
            vec![format!("-{} days", env_days).into()],
        )
        .unwrap_or(0) as i64;

    // 过期待支付订单：先关单（把 pending 且已过支付窗口的置为 closed）
    let pending_before = state
        .db
        .count("SELECT COUNT(*) FROM subscription_orders WHERE status = 'pending'", vec![]);
    crate::subscription::close_expired_orders(state);
    let pending_after = state
        .db
        .count("SELECT COUNT(*) FROM subscription_orders WHERE status = 'pending'", vec![]);
    rep.closed_orders = (pending_before - pending_after).max(0);

    // 客户端日志包：复用既有逻辑（删行 + 删磁盘文件），返回删了几行
    let before = state.db.count("SELECT COUNT(*) FROM client_logs", vec![]);
    crate::bootstrap::prune_client_logs(state, "维护");
    let after = state.db.count("SELECT COUNT(*) FROM client_logs", vec![]);
    rep.stale_client_logs = (before - after).max(0);

    if rep.deleted_rows() > 0 {
        crate::db::save_db();
        eprintln!(
            "[维护] 清理完成：验证码 {} / IP封禁 {} / 孤儿登录 {} / 孤儿使用 {} / 环境上报 {} / 环境封禁 {} / 客户端日志 {}",
            rep.expired_codes,
            rep.expired_ip_bans,
            rep.orphan_login_logs,
            rep.orphan_usage_logs,
            rep.stale_env_reports,
            rep.stale_env_bans,
            rep.stale_client_logs
        );
    }
    rep
}

/// 第 2 步：回收空间 + 更新统计。
///
/// ⚠️ `VACUUM` 会**重建整个库文件**：期间需要 2× 磁盘空间，且会拿写锁。
/// 库只有几百 KB ~ 几十 MB，秒级完成；失败（例如有并发写）只记日志，下次再试。
pub fn compact(state: &Arc<AppState>, report: &mut SweepReport) {
    let before = file_bytes(&db_path_of(state));
    report.bytes_before = before;

    // 先让查询计划统计跟上数据分布（不锁库、极快）。
    // ⚠️ 实测：`ANALYZE` 会往 sqlite_stat1 写行，反而让库变大（436 KB → 468 KB），
    //    所以只在真的 VACUUM 时才跑（重建时顺带把统计一起压实），否则跳过。
    {
        let conn = state.db.conn();
        if let Err(e) = conn.execute_batch("PRAGMA optimize;") {
            report.notes.push(format!("optimize 失败: {}", e));
        }
    }

    // WAL 不是默认开启，但若历史上开过，这里顺手把 wal 截断掉，避免空占磁盘
    let journal = pragma_text(state, "journal_mode").to_lowercase();
    if journal == "wal" {
        let conn = state.db.conn();
        let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    }

    let free_pages = pragma_i64(state, "freelist_count");
    if free_pages > 0 {
        // 真正的空间回收：整库重建。失败不致命（下次维护再来）。
        let result = {
            let conn = state.db.conn();
            conn.execute_batch("VACUUM;")
        };
        match result {
            Ok(()) => {
                report.vacuumed = true;
                // VACUUM 之后再分析一次，索引统计才准（此时重建已完成，写入的统计不会撑大文件）
                let conn = state.db.conn();
                if let Err(e) = conn.execute_batch("ANALYZE;") {
                    report.notes.push(format!("analyze 失败: {}", e));
                }
            }
            Err(e) => {
                report.notes.push(format!("VACUUM 未执行（下次重试）: {}", e));
            }
        }
    } else {
        report.notes.push("没有空闲页，跳过 VACUUM".to_string());
    }

    report.bytes_after = file_bytes(&db_path_of(state));
}

/// 完整整理（清数据 + 回收空间）。
pub fn run(state: &Arc<AppState>) -> SweepReport {
    let mut rep = sweep_rows(state);
    compact(state, &mut rep);
    crate::db::set_setting(&state.db, "last_maintenance_at", &crate::util::now_iso());
    eprintln!(
        "[维护] 完成：删除 {} 行，库 {} KB → {} KB（{}）",
        rep.deleted_rows(),
        rep.bytes_before / 1024,
        rep.bytes_after / 1024,
        if rep.vacuumed { "已重建" } else { "未重建" }
    );
    rep
}

/// 只清数据不重建（给「不想锁库」的场景用）
pub fn run_sweep_only(state: &Arc<AppState>) -> SweepReport {
    let mut rep = sweep_rows(state);
    rep.bytes_before = file_bytes(&db_path_of(state));
    rep.bytes_after = rep.bytes_before;
    rep.notes.push("仅清理数据，未重建库文件".to_string());
    rep
}

/// 后台定时器：启动后 90 秒跑第一次，之后每 interval_hours 小时一次。
pub fn spawn_scheduler(state: Arc<AppState>) {
    tokio::spawn(async move {
        // 启动自检/播种刚跑完，让登录等热路径先稳定下来
        tokio::time::sleep(std::time::Duration::from_secs(90)).await;
        loop {
            if auto_enabled(&state) {
                let st = Arc::clone(&state);
                // VACUUM 是阻塞操作，丢到阻塞线程池，别占 tokio worker
                let _ = tokio::task::spawn_blocking(move || run(&st)).await;
            } else {
                eprintln!("[维护] 自动整理已关闭（auto_maintenance_enabled=0），跳过本轮");
            }
            let hours = interval_hours(&state).max(1) as u64;
            tokio::time::sleep(std::time::Duration::from_secs(hours * 3600)).await;
        }
    });
}
