//! 旧版客户端用户数据迁移工具：
//!   cargo run -p kun-app --example migrate_state -- [--dry-run]
//! 从 %LOCALAPPDATA%\KunClient 与 %TEMP%\KunClient 迁到 KUN_STATE_ROOT（默认 %LOCALAPPDATA%\KunClientState）。

use kun_app::migrate::{legacy_roots, migrate_legacy_state, print_report, target_root};

fn main() {
    let dry_run = std::env::args().any(|a| a == "--dry-run");
    let roots = legacy_roots();
    let target = target_root();
    println!("legacy roots: {:?}", roots.iter().map(|p| p.display().to_string()).collect::<Vec<_>>());
    println!("target root : {}", target.display());
    println!("dry run     : {}", dry_run);
    let report = migrate_legacy_state(&roots, &target, dry_run);
    print_report(&report);
    if !report.verify_failed.is_empty() || !report.errors.is_empty() {
        std::process::exit(1);
    }
}
