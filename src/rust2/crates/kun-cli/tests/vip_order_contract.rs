//! VIP 认证顺序契约测试。
//!
//! 背景（真机日志 2026-12-06，SM8250 / Xiaomi，COM3）：
//!
//! ```text
//! Programmer 传输完成
//! 刷机通道已就绪（第 3 次 NOP，300 ms）
//! 刷机通道: ERROR: Only nop and sig tag can be recevied before authentication.
//! 通道配置未通过，分包大小 上限降为 1024 KiB 重试
//! 刷机通道: ERROR: Only nop and sig tag can be recevied before authentication.
//! 失败：配置存储失败：ERROR: Only nop and sig tag can be recevied before authentication.
//! ```
//!
//! 设备的意思是「认证完成前只接受 nop / sig 标签」，但客户端在 programmer 传完后
//! **立刻** `configure`，认证根本没做。第二个问题：资料目录里已自动发现 Digest/Sign，
//! 常规刷机路径却一个都没往下传（只有独立的「OPPO VIP 验证」菜单会传）。
//!
//! 这两个 bug 的共同特征是「顺序 / 传递」问题，**编译能过、UI 看着也对**，
//! 只有真机能发现。所以这里用源文件契约把它们钉住。

use std::path::Path;

fn read(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取 {} 失败：{e}", path.display()))
}

/// `configure_storage_with_vip` 必须存在，且带 VIP 时走 `initialize_oplus_vip`。
#[test]
fn configure_has_a_vip_aware_variant() {
    let src = read("../kun-app/src/edl_session.rs");
    assert!(
        src.contains("pub fn configure_storage_with_vip"),
        "缺少带 VIP 的 configure 变体 —— 设备要求认证后才能 configure"
    );
    assert!(
        src.contains("initialize_oplus_vip"),
        "configure_storage_with_vip 必须调用 initialize_oplus_vip 完成认证"
    );
}

/// 带 VIP 时**不能**再单独调 configure —— 认证流程内部已经 configure 过了。
#[test]
fn vip_path_does_not_configure_twice() {
    let src = read("../kun-app/src/edl_session.rs");
    let start = src
        .find("pub fn configure_storage_with_vip")
        .expect("找不到 configure_storage_with_vip");
    let body = &src[start..];
    let end = body.find("\n}").unwrap_or(body.len());
    let body = &body[..end];
    // 认证分支里只允许出现 initialize_oplus_vip；
    // `client.configure(storage)` 只能出现在 None 分支。
    let vip_idx = body.find("initialize_oplus_vip").expect("缺少认证调用");
    let plain_idx = body.find("client.configure(storage)").expect("缺少非 VIP 分支");
    assert!(
        plain_idx > vip_idx,
        "configure 必须在认证之后（或只在无 VIP 分支里），否则又回到「未认证就配置」"
    );
}

/// programmer 上传后的 configure 必须走带 VIP 的版本。
#[test]
fn programmer_upload_uses_vip_aware_configure() {
    let src = read("src/main.rs");
    // 定位 open_programmer 函数体
    let start = src
        .find("fn open_programmer(")
        .expect("找不到 open_programmer");
    let rest = &src[start..];
    let end = rest.find("\nfn ").unwrap_or(rest.len());
    let body = &rest[..end];
    assert!(
        body.contains("configure_storage_with_vip"),
        "open_programmer 里必须用 configure_storage_with_vip，否则 VIP 机型必然失败"
    );
    assert!(
        body.contains("vip"),
        "open_programmer 需要接收 VIP 参数"
    );
}

/// `open_programmer` 的签名必须带 VIP 参数。
#[test]
fn open_programmer_signature_takes_vip() {
    let src = read("src/main.rs");
    let line = src
        .lines()
        .find(|l| l.contains("fn open_programmer("))
        .expect("找不到 open_programmer 定义");
    assert!(
        line.contains("vip") && line.contains("VipAuth"),
        "open_programmer 签名应包含 Option<VipAuth>：{line}"
    );
}

/// 所有 configure 调用点都必须带 VIP —— 漏一个就有一类机型必失败。
#[test]
fn every_configure_call_site_passes_vip() {
    let src = read("src/main.rs");
    let mut checked = 0;
    for (i, line) in src.lines().enumerate() {
        let t = line.trim();
        // 只关心真正的调用（不是函数定义）
        if (t.contains("configure_storage(") || t.contains("configure_storage_with_vip("))
            && !t.starts_with("pub fn")
            && !t.starts_with("fn ")
        {
            checked += 1;
            // 调用可能跨行，往下看 6 行找 vip
            let window: String = src
                .lines()
                .skip(i)
                .take(6)
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                window.contains("vip"),
                "第 {} 行的 configure 调用没传 VIP：{t}",
                i + 1
            );
        }
    }
    assert!(checked > 0, "没找到任何 configure 调用点");
}

/// UI 侧必须把自动发现的 VIP 材料附加到**每个** EDL 动作上。
#[test]
fn ui_auto_attaches_vip_to_edl_actions() {
    let src = read("../kun-ui/src/main.rs");
    assert!(
        src.contains("fn discovered_vip"),
        "缺少 discovered_vip —— VIP 材料没被常规刷机路径用上"
    );
    // submit_edl 里必须附加 --vip-digest / --vip-sign
    let start = src.find("fn submit_edl").expect("找不到 submit_edl");
    let rest = &src[start..];
    let end = rest.find("\nfn ").unwrap_or(rest.len());
    let body = &rest[..end];
    assert!(
        body.contains("--vip-digest") && body.contains("--vip-sign"),
        "submit_edl 必须自动附加 VIP 参数，否则认证永远不会发生"
    );
    assert!(
        body.contains("discovered_vip"),
        "submit_edl 应通过 discovered_vip() 读取自动发现的材料"
    );
}

/// `vip_auth` 必须用借用而不是 Box::leak（泄漏内存换 'static）。
#[test]
fn vip_auth_does_not_leak() {
    let src = read("src/main.rs");
    let start = src.find("fn vip_auth(").expect("找不到 vip_auth");
    let rest = &src[start..];
    let end = rest.find("\n}").unwrap_or(rest.len());
    let body = &rest[..end];
    assert!(
        !body.contains("Box::leak"),
        "vip_auth 不能用 Box::leak —— 每次刷机都会泄漏两个 String"
    );
}
