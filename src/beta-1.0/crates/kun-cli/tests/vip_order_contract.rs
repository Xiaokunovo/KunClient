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

/// 🔴 真机事故（beta-19.13，欧加 8Gen3 / SM8650）：带 VIP 三件套（刷机通道.melf +
/// Digest.elf + Sign.bin）仍先进 Sahara 命令态查设备信息，退出命令态后传 Programmer 时
/// 设备 READ_DATA offset 反复倒退（offset=186488 / 已传 194996）被流保护中止 →
/// 误报「连接失败」，接着自动 --resume 又白等 13 秒。
/// 对齐 C++ EdlWorker：`uploadProgrammer(…, /*querySaharaIdentity=*/ !vipPackage.enabled, …)`
/// —— VIP 模式跳过命令态查询，直接进映像传输。
#[test]
fn vip_upload_skips_sahara_command_mode() {
    let src = read("src/main.rs");
    let start = src.find("fn open_programmer(").expect("找不到 open_programmer");
    let rest = &src[start..];
    let end = rest.find("\nfn ").unwrap_or(rest.len());
    let body = &rest[..end];
    assert!(
        body.contains("let skip_identity = skip_identity || vip.is_some();"),
        "open_programmer 必须把「带 VIP」并入 skip_identity —— 否则设备进过命令态后传引导会 READ_DATA 倒退"
    );
    // 上传调用仍必须用取反后的 !skip_identity 作为 query_sahara_identity
    assert!(
        body.contains("!skip_identity"),
        "upload_programmer / upload_sahara_images 必须传 !skip_identity"
    );
}

/// 🔴 真机事故（beta-19.17，欧加 8Gen3 / SM8650）：带 VIP 三件套时，programmer 传完后
/// 客户端仍先做 NOP 就绪探测（`wait_until_ready` → `<nop value="ping" />`），设备回：
///
/// ```text
/// 刷机通道: ERROR: VIP img authentication failed with smc_status = 0xfffffffe, rsp_0 = 0x40000b
/// 刷机通道: ERROR: Verifying signature failed with 7
/// 刷机通道: ERROR: Authentication of signed hash failed 0
/// 刷机通道: ERROR: Failed to read XML command -1
/// 通道配置未完成（等待刷机通道启动失败……programmer 未应答 NOP）
/// ```
///
/// OPPO VIP programmer 启动后等的是首个 RAW 包 = 签名分区表（Digest），不是 `<nop>`；
/// 对齐 C++ `EdlWorker.cpp`：带 VIP 时直接 `initialize_oplus_vip`（内部等 Partition Info
/// 请求 / 预发送 Digest），NOP 探测只留给非 VIP 路径。
#[test]
fn vip_auth_does_not_nop_probe_before_digest() {
    let src = read("../kun-app/src/edl_session.rs");
    let start = src
        .find("pub fn configure_storage_with_vip")
        .expect("找不到 configure_storage_with_vip");
    let body = &src[start..];
    let end = body.find("\n}").unwrap_or(body.len());
    let body = &body[..end];
    let vip_idx = body.find("initialize_oplus_vip").expect("缺少 VIP 认证调用");
    let wait_idx = body
        .find("wait_until_ready")
        .expect("非 VIP 分支仍应有 NOP 就绪探测");
    assert!(
        vip_idx < wait_idx,
        "带 VIP 时不能先 wait_until_ready（NOP）再 initialize_oplus_vip：\
         programmer 会把首个 NOP 当签名表验签失败后失联；NOP 探测只能放在非 VIP 分支"
    );
}

/// 每条命令都会新建 FirehoseClient：认证已在 `ensure_firehose` 里做过，后续只能用
/// `resume_oplus_vip` 把签名标签/VIP 标记带进新实例，**不能**再次 `initialize_oplus_vip`
/// （对已认证会话重放 RAW Digest 会触发 "Failed to read XML command" / VIP 验签失败）。
#[test]
fn cli_commands_resume_vip_instead_of_reinitializing() {
    let src = read("src/main.rs");
    let start = src
        .find("fn resume_vip_if_requested")
        .expect("缺少 resume_vip_if_requested");
    let rest = &src[start..];
    let end = rest.find("\n}").unwrap_or(rest.len());
    let body = &rest[..end];
    assert!(
        body.contains("resume_oplus_vip"),
        "新 FirehoseClient 实例必须用 resume_oplus_vip 恢复 VIP 状态"
    );
    assert!(
        !body.contains("initialize_oplus_vip"),
        "命令阶段不能再跑一遍 initialize_oplus_vip（认证已在 ensure_firehose 完成）"
    );
    assert!(
        !src.contains(".initialize_oplus_vip("),
        "kun-cli 命令处理层不应直接调用 initialize_oplus_vip —— 认证归 ensure_firehose / \
         configure_storage_with_vip 统一负责"
    );
}

/// `--resume` + VIP 必须接管现有会话，而不是重放 Digest。
///
/// UI 的每个后续动作（第二次读分区 / 刷写 / 擦除…）都带 `--resume` + VIP 参数；
/// 认证已在首轮完成，这里再走 `configure_storage_with_vip(…, Some(vip))` →
/// `initialize_oplus_vip` 就会把 RAW Digest 灌进只认 XML 的已认证 programmer。
/// 对齐 C++ EdlWorker 直连接管：`adopt_firehose`（NOP 探活 → getstorageinfo → 已配置直接复用）。
#[test]
fn vip_resume_adopts_existing_session_without_digest_replay() {
    let src = read("src/main.rs");
    let start = src.find("fn ensure_firehose(").expect("找不到 ensure_firehose");
    let rest = &src[start..];
    let end = rest.find("fn reopen_for_sahara(").unwrap_or(rest.len());
    let body = &rest[..end];
    let resume_idx = body.find("if has_flag(args, \"resume\")").expect("找不到 --resume 分支");
    let log_idx = body
        .find("检测设备当前通信状态")
        .expect("找不到 resume 分支之后的主动探测日志");
    let resume_block = &body[resume_idx..log_idx];
    assert!(
        resume_block.contains("if vip_auth(args).is_some()"),
        "--resume 分支必须单独判 VIP 材料"
    );
    assert!(
        resume_block.contains("adopt_firehose("),
        "--resume + VIP 必须走 adopt_firehose 接管现有会话（NOP 探活 → getstorageinfo）"
    );
    assert!(
        !resume_block.contains("initialize_oplus_vip("),
        "--resume 分支不能调 initialize_oplus_vip（会重放 RAW Digest 打死已认证会话）"
    );
    let cfg_idx = resume_block
        .find("configure_storage_with_vip(")
        .expect("非 VIP 的 --resume 仍走 configure_storage_with_vip");
    let cfg_window: String = resume_block[cfg_idx..].chars().take(200).collect();
    assert!(
        !cfg_window.contains("vip_auth(args)"),
        "非 VIP 的 --resume 调用不能把 vip_auth(args) 传进去"
    );
}

/// VIP 认证失败必须直接报「OPPO VIP 原生协议失败」，不能重开端口再 ping NOP。
///
/// 认证失败后的 VIP programmer 不在 XML 命令态，再发 `<nop>` 会复现 beta-19.17 的
/// `VIP img authentication failed` 级联，还会把真因盖成「重连后设备未响应」。
/// 对齐 C++ EdlWorker：`initializeOplusVip` 失败直接 fail。
#[test]
fn vip_auth_failure_fails_fast_without_reopen_ping() {
    let src = read("src/main.rs");
    let start = src.find("fn open_programmer(").expect("找不到 open_programmer");
    let rest = &src[start..];
    let end = rest.find("\nfn ").unwrap_or(rest.len());
    let body = &rest[..end];
    let configure_idx = body
        .find("configure_storage_with_vip(")
        .expect("open_programmer 必须走 configure_storage_with_vip");
    let fail_fast_idx = body
        .find("OPPO VIP 原生协议失败")
        .expect("缺少 VIP 认证失败的快速失败文案");
    let reopen_idx = body
        .find("reopen_after_bootstrap")
        .expect("非 VIP 的 9008devprg 重连兜底应保留");
    assert!(
        configure_idx < fail_fast_idx && fail_fast_idx < reopen_idx,
        "VIP 认证失败分支必须在 configure 之后、reopen_after_bootstrap 之前直接返回"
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
