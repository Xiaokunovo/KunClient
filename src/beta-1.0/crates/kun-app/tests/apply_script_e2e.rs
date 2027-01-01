//! 应用内更新的安装脚本（`build_apply_update_script`）真实执行测试：
//! 把旧 exe 改名 .bak → 复制新 exe → **替换成功后立即删除 .bak** → 启动新 exe → 清理新包与脚本。
//! 只在 Windows 上跑（脚本是 .cmd）。

#![cfg(windows)]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use kun_app::update::build_apply_update_script;

fn wait_until(mut cond: impl FnMut() -> bool, timeout: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if cond() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    cond()
}

#[test]
fn apply_script_replaces_exe_and_deletes_backup() {
    let base: PathBuf = Path::new(env!("CARGO_TARGET_TMPDIR")).join("apply-script-e2e");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();

    let old = base.join("KunClient.exe");
    let new = base.join("KunClient-new.exe");
    let bak = base.join("KunClient.exe.bak");

    // 旧 exe：无害的系统小工具（能被 start 启动并立刻退出）；新 exe：内容不同的占位数据。
    std::fs::copy(r"C:\Windows\System32\hostname.exe", &old).unwrap();
    std::fs::write(&new, b"MZ-new-package-bytes").unwrap();
    let old_bytes = std::fs::read(&old).unwrap();

    let script = build_apply_update_script(&old.to_string_lossy(), &new.to_string_lossy());
    assert!(script.contains("del /f /q \"%BAK%\""), "脚本应在替换成功后删除 .bak：\n{script}");
    let script_path = base.join("apply.cmd");
    std::fs::write(&script_path, script.as_bytes()).unwrap();

    let status = std::process::Command::new("cmd")
        .args(["/c", script_path.to_str().unwrap()])
        .current_dir(&base)
        .status()
        .unwrap();
    assert!(status.success(), "安装脚本应成功退出（复制成功分支），实际 {status:?}");

    // 旧 exe 已被替换为新内容，且原 exe 不是旧内容了
    assert_eq!(std::fs::read(&old).unwrap(), b"MZ-new-package-bytes", "当前 exe 应被替换成新包");
    assert_ne!(std::fs::read(&old).unwrap(), old_bytes);
    // 替换成功后立即删除 .bak，不留备份
    assert!(!wait_until(|| bak.exists(), Duration::from_millis(300)), "替换成功后不应留下 .bak 备份");
    // 新包临时文件被脚本删掉
    assert!(wait_until(|| !new.exists(), Duration::from_secs(5)), "更新包临时文件应被清理");
    // 脚本自删除
    assert!(wait_until(|| !script_path.exists(), Duration::from_secs(5)), "安装脚本应自删除");

    let _ = std::fs::remove_dir_all(&base);
}