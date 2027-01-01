//! 把协议层日志翻译成普通用户能看懂的话。
//!
//! 背景：日志原本直接透传 CLI / 协议层的措辞（`Sahara 握手`、`Firehose configure`、
//! `m:connect-read-gpt`、`RAW 读取完`…）。开发看着没问题，但对只想「刷个机」的
//! 用户来说几乎不可读 —— 他不知道 Sahara 是什么，也不知道 `m:xxx` 是什么。
//!
//! 做法：**在显示层替换术语**，不改协议层文案。原始文本仍写进导出日志
//! （`export-logs` 用的是 `OperationLog` 里保存的原文），所以排障不受影响。
//!
//! 替换原则：
//!   1. 术语 → 日常词（Sahara → 引导阶段，Firehose → 刷机通道，GPT → 分区表）；
//!   2. 内部命令前缀（`m:`、`[Workbench]`、`[MTK 刷写]`）→ 去掉或改成人话；
//!   3. **不臆造进度**：只做措辞转换，不把「等待」说成「完成」。

/// 术语替换表：`(原始, 替换)`。
///
/// 顺序有意义 —— 长串在前，避免「Firehose 已配置」被「Firehose」先替换成
/// 半句话。表里只放**确定等价**的映射，拿不准的宁可留原文。
const GLOSSARY: &[(&str, &str)] = &[
    // ── 协议名 ──
    ("Sahara 多镜像传输完成", "引导文件传输完成"),
    ("Sahara 多镜像传输", "引导文件传输"),
    ("Sahara 握手", "连接设备"),
    ("Sahara 设备信息", "设备信息"),
    ("Sahara 版本", "引导版本"),
    ("Sahara 唤醒", "尝试重新连接设备"),
    ("Sahara 请求镜像", "正在发送引导文件"),
    ("Sahara 镜像", "引导文件"),
    ("Sahara 已结束", "引导阶段结束"),
    ("Sahara", "设备引导"),
    ("等待 Firehose 就绪", "等待刷机通道就绪"),
    ("等待 Firehose", "等待刷机通道"),
    ("Firehose 重启到系统", "让设备重启进入系统"),
    ("Firehose 重启到 Recovery", "让设备重启进入 Recovery"),
    ("Firehose 重启到 FastbootD", "让设备重启进入 FastbootD"),
    ("Firehose 已配置", "刷机通道已就绪"),
    ("Firehose 已就绪", "刷机通道已就绪"),
    ("Firehose 就绪", "刷机通道就绪"),
    ("Firehose 启动检查", "等待刷机通道启动"),
    ("Firehose 存储", "设备存储"),
    ("Firehose 探测", "检测刷机通道"),
    ("Firehose 日志", "设备日志"),
    ("Firehose", "刷机通道"),
    // ── 数据与分区 ──
    ("GPT 分区表", "分区表"),
    ("RAW 读取完", "读取完成"),
    ("RAW 写入完", "写入完成"),
    ("RAW 读取", "读取数据"),
    ("RAW 写入", "写入数据"),
    ("RAW 擦除", "擦除数据"),
    ("RAW 模式", "数据模式"),
    ("RAW", "数据"),
    ("逐 LUN", "逐个分区组"),
    ("LUN", "分区组"),
    ("payload", "分包大小"),
    ("Payload", "分包大小"),
    // ── 状态词 ──
    ("configure 未通过", "通道配置未通过"),
    ("Configure 未完成", "通道配置未完成"),
    ("configure", "配置通道"),
    ("Configure", "配置通道"),
    ("ACK 超时", "设备无响应"),
    ("NAK", "设备拒绝"),
    // ── 内部标记 ──
    ("m:connect-read-gpt", "读取分区表"),
    ("m:read-gpt-file", "读取分区表文件"),
    ("m:write-gpt", "写入分区表"),
    ("m:storage-info", "读取存储信息"),
    ("m:chip-info", "读取存储芯片信息"),
    ("m:edl-info", "读取设备信息"),
    ("m:reboot-system", "重启到系统"),
    ("m:reboot-edl", "重启到刷机模式"),
    ("m:reboot-recovery", "重启到恢复模式"),
    ("m:reboot-fastboot", "重启到引导模式"),
    ("m:reboot-fastbootd", "重启到快速引导模式"),
    ("m:mtk-flash", "MTK 刷写"),
    ("m:mtk-scan", "检测 MTK 设备"),
    ("m:mtk-info", "读取 MTK 设备信息"),
    ("m:mtk-reboot-normal", "重启 MTK 到系统"),
    ("m:mtk-reboot-fastboot", "重启 MTK 到引导模式"),
    ("m:mtk-read-table", "读取 MTK 分区表"),
    ("m:mtk-read-partition", "读取 MTK 分区"),
    ("m:mtk-erase-selected", "擦除 MTK 分区"),
    ("m:mtk-pick-dir", "选择 MTK 固件目录"),
    ("m:mtk-auto-detect", "自动识别 MTK 固件"),
    ("m:mtk-da-info", "读取 MTK 引导信息"),
    ("m:adb-devices", "检测 ADB 设备"),
    ("m:fastboot-devices", "检测 Fastboot 设备"),
    ("m:factory-reset", "恢复出厂设置"),
    ("m:erase-part", "擦除分区"),
    ("m:flash-package", "刷入固件"),
    ("m:baseband-backup", "备份基带"),
    ("m:check-bcb", "检查启动残留"),
    ("m:clear-bcb", "清除启动残留"),
    ("m:export-gpt-csv", "导出分区表"),
    ("m:export-gpt-txt", "导出分区表"),
    ("m:unmapped:", "未接入的菜单项："),
    ("m:", ""),
    // ── 模块标签 ──
    ("[Workbench]", "[主界面]"),
    ("[MTK 刷写]", "[MTK 刷写]"),
    ("[连接并读分区]", "[读取分区表]"),
    ("[读分区表]", "[读取分区表]"),
    // ── MTK / 引导文件术语 ──
    // DA 是 Download Agent（联发科的下载代理），BROM 是 Boot ROM。
    // 用户只需要知道「引导文件」和「设备引导模式」。
    ("MTK_AllInOne_DA.bin", "MTK 引导文件"),
    ("请先选 DA 文件", "请先选择 MTK 引导文件"),
    ("DA 文件", "引导文件"),
    ("读取 DA 信息", "读取引导信息"),
    ("真实 BROM/DA 链路", "MTK 引导通道"),
    ("BROM/DA", "引导通道"),
    ("BROM", "设备引导模式"),
    ("DA 链路", "引导通道"),
    ("DA 模式", "引导模式"),
    ("DA 信息", "引导信息"),
    ("DA 发送完成", "引导文件发送完成"),
    ("DA", "引导文件"),
];

/// 日志行尾的结果标记。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mark {
    /// 不显示标记（过程性消息，还没有结论）。
    None,
    /// 绿色 OKAY。
    Okay,
    /// 红色 ERROR。
    Error,
}

impl Mark {
    pub fn text(self) -> &'static str {
        match self {
            Mark::None => "",
            Mark::Okay => "OKAY",
            Mark::Error => "ERROR",
        }
    }
}

/// 由日志级别推断结果标记。
///
/// 约定：`level 1` = 成功、`level 3` = 失败、其余是过程消息。
/// 这样调用方**不用每条都手动传标记** —— 已有的几百处 `push_log(...,1)` /
/// `push_log(...,3)` 自动获得 OKAY / ERROR，避免改漏。
pub fn mark_for_level(level: i32) -> Mark {
    match level {
        1 => Mark::Okay,
        3 => Mark::Error,
        _ => Mark::None,
    }
}

/// 内部命令名 → 用户看得懂的动作名（用于「正在…」/「…完成」句式）。
///
/// 例：`m:reboot-edl` → `重启到刷机模式`，于是日志读起来是
/// 「正在重启到刷机模式」…「重启到刷机模式 OKAY」。
pub fn action_name(command: &str) -> String {
    // 🔴 分区刷写判断必须在 ACTIONS 表**之前**：
    //    `edl write boot` 的首词是 `edl`，表里也有 `("edl", "刷机操作")`，
    //    先查表就会把「刷写 boot」吞成泛泛的「刷机操作」（实测踩过）。
    if let Some(part) = write_target(command) {
        return format!("刷写 {part}");
    }
    let head = command.split_whitespace().next().unwrap_or(command);
    for (from, to) in ACTIONS {
        if head == *from {
            return (*to).to_string();
        }
    }
    humanize(command)
}

/// 从刷写类命令里取出分区名，供「刷写 boot」这种文案使用。
fn write_target(command: &str) -> Option<&str> {
    let mut parts = command.split_whitespace();
    let first = parts.next()?;
    // 两种写法都要吃下：
    //   `edl write boot`（子命令）
    //   `erase userdata` / `flash boot`（动词直接打头）
    let after_verb = if matches!(first, "edl" | "flash") {
        let verb = parts.next()?;
        if !matches!(verb, "write" | "erase" | "flash") {
            return None;
        }
        parts
    } else if matches!(first, "erase") {
        parts
    } else {
        return None;
    };
    // 跳过选项**及其取值**，找第一个真正的裸词。
    //
    // 🔴 `--port COM3` 里的 `COM3` 不以 `-` 开头，只看前缀会把它当分区名，
    //    于是「刷写 boot」变成「刷写 COM3」（实测踩过）。
    let mut skip_value = false;
    for p in after_verb {
        if skip_value {
            skip_value = false;
            continue;
        }
        if p.starts_with("--") {
            // 形如 `--port COM3`：这个选项后面还跟一个值。
            skip_value = true;
            continue;
        }
        if p.starts_with('-') {
            continue;
        }
        return Some(p);
    }
    None
}

/// 命令名 → 动作名对照表。
const ACTIONS: &[(&str, &str)] = &[
    ("m:reboot-system", "重启到系统"),
    ("m:reboot-edl", "重启到刷机模式"),
    ("m:reboot-recovery", "重启到恢复模式"),
    ("m:reboot-fastboot", "重启到引导模式"),
    ("m:reboot-fastbootd", "重启到快速引导模式"),
    ("m:connect-read-gpt", "读取分区表"),
    ("m:read-gpt-file", "读取分区表文件"),
    ("m:write-gpt", "写入分区表"),
    ("m:storage-info", "读取存储信息"),
    ("m:chip-info", "读取存储芯片信息"),
    ("m:mtk-flash", "MTK 刷写"),
    ("m:mtk-scan", "检测 MTK 设备"),
    ("m:factory-reset", "恢复出厂设置"),
    ("m:erase-part", "擦除分区"),
    ("m:flash-package", "刷入固件"),
    ("m:baseband-backup", "备份基带"),
    ("m:check-bcb", "检查启动残留"),
    ("m:clear-bcb", "清除启动残留"),
    ("m:export-gpt-csv", "导出分区表"),
    ("m:export-gpt-txt", "导出分区表"),
    ("m:adb-devices", "检测 ADB 设备"),
    ("m:fastboot-devices", "检测 Fastboot 设备"),
    ("edl", "刷机操作"),
];

/// 分区表读取结果的文案：有数据说数量，没数据说「无数据」。
///
/// 用户明确要求「读取到分区 LUN0-6，没有就说分区无数据」——
/// 所以这里返回的是**完整一句话**，不是单纯的数字。
pub fn partition_table_summary(rows_by_lun: &[(u32, u32)]) -> String {
    let non_empty: Vec<(u32, u32)> = rows_by_lun.iter().copied().filter(|(_, n)| *n > 0).collect();
    if non_empty.is_empty() {
        return "分区无数据".to_string();
    }
    if non_empty.len() == 1 {
        let (lun, rows) = non_empty[0];
        return format!("分区 LUN{lun}：{rows} 个分区");
    }
    // 多 LUN：压成 `LUN0-6` 这种区间写法，避免把 7 个 LUN 列一长串。
    let luns: Vec<u32> = non_empty.iter().map(|(l, _)| *l).collect();
    let total: u32 = non_empty.iter().map(|(_, n)| *n).sum();
    let range = if luns.windows(2).all(|w| w[1] == w[0] + 1) {
        format!("LUN{}-{}", luns[0], luns[luns.len() - 1])
    } else {
        format!("LUN{}", luns.iter().map(u32::to_string).collect::<Vec<_>>().join(","))
    };
    format!("分区 {range}：共 {total} 个分区")
}

/// 从冗长的失败状态串里提炼**一句**人能看懂的原因。
///
/// 底层 status 常常长这样：
/// `ADB 方式未成功，改试 Fastboot；Fastboot 方式超时：设备没有响应`
/// 整串写进日志会把行撑到三行，结论被淹没。这里按「设备状态」归并成一句话。
pub fn failure_reason(status: &str) -> String {
    let s = humanize(status);
    // 所有链路都指向「设备没连上」时，统一成一句最有用的话。
    let no_device = s.contains("设备没有响应")
        || s.contains("未探测到")
        || s.contains("未找到设备")
        || s.contains("没有可用的设备");
    if no_device {
        return "设备没有响应，请确认已连接并进入对应模式".to_string();
    }
    if s.contains("还没有分区表") || s.contains("请先读分区表") {
        return "还没有读取分区表，请先读分区表".to_string();
    }
    if s.contains("未选择分区") {
        return "还没有选择分区".to_string();
    }
    // 串口打不开是最常见的失败：给可操作的建议，而不是复述「参数错误」。
    if s.contains("打开") && s.contains("失败") && (s.contains("COM") || s.contains("串口")) {
        return "串口打不开，请换一个端口，或检查设备驱动是否装好".to_string();
    }
    if s.contains("请先选择") || s.contains("未选择") {
        return "请先选择要操作的文件".to_string();
    }
    // 兜底：整串确实很短就原样用，否则截到第一句。
    if s.chars().count() <= 60 {
        return s;
    }
    s.split(['；', ';', '。']).next().unwrap_or(&s).trim().to_string()
}

/// 去掉「动作名：」这类与行首标记重复的前缀。
///
/// 失败行在 UI 里是「动作名：原因」，但底层 status 有时自己也带一层
/// 「动作名：…」，拼完就变成 `读取分区表：取读分区表：失败`。
/// 这里把值与标签相同的那一段削掉。
pub fn dedupe_label(label: &str, reason: &str) -> String {
    let r = reason.trim();
    // 形如「<label>：<其余>」→ 只留其余；或干脆就是 label 本身 → 留空。
    for sep in ['：', ':'] {
        let prefix = format!("{label}{sep}");
        if let Some(rest) = r.strip_prefix(&prefix) {
            let rest = rest.trim();
            return if rest.is_empty() { String::new() } else { rest.to_string() };
        }
    }
    if r == label { return String::new(); }
    r.to_string()
}

/// 一个动作执行完该写什么日志。
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// 已提交后台、还没结果 —— 不写结论行。
    Pending,
    /// 成功：只写动作名。
    Ok,
    /// 失败：写动作名 + 归纳后的原因。
    Failed(String),
    /// 测试版占位功能。
    Placeholder,
}

/// 判定动作结果该怎么记日志。
///
/// 🔴 `status` 为空是 `submit_edl` 的**约定**：已交给后台线程、结果稍后由线程
/// 自己写。历史 bug：空状态被当成「没失败」→ 打了 OKAY，而下一行就是 ERROR，
/// 等于把「已提交」谎报成「已成功」（2026-12 实测发现）。
pub fn outcome(level_is_failure: bool, status: &str) -> Outcome {
    if status.is_empty() {
        return Outcome::Pending;
    }
    if status.contains("占位") {
        return Outcome::Placeholder;
    }
    if level_is_failure || status.contains("失败") {
        return Outcome::Failed(failure_reason(status));
    }
    Outcome::Ok
}

/// 把一条协议日志翻译成用户可读的文案。
pub fn humanize(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let mut out = trimmed.to_string();

    // 行首的符号标记换成文字。
    //
    // 🔴 必须在 trim **之后**单独处理：`  ✗ xxx` 里的前导空格已被 trim 掉，
    //    把它放进 GLOSSARY 会永远匹配不到（实测踩过）。
    for (mark, word) in [("✗", "失败："), ("✓", "完成："), ("⚠", "注意：")] {
        if let Some(rest) = out.strip_prefix(mark) {
            out = format!("{word}{}", rest.trim_start());
            break;
        }
    }

    for (from, to) in GLOSSARY {
        if out.contains(from) {
            out = out.replace(from, to);
        }
    }
    // 连续空格收敛（多处删除会留下空档）。
    while out.contains("  ") {
        out = out.replace("  ", " ");
    }
    out.trim().to_string()
}

/// 去掉 `[模块]` 这类对用户没意义的标签前缀。
///
/// `[MTK 刷写]`、`[预检计划]`、`[写回 GPT]` 是开发给自己看的分区标记；
/// 用户面对的是「刷 MTK」这件事本身，前面挂个方括号只是噪音。
/// 但 `[端口]`、`[投屏]`、`[主界面]` 提供了**必要上下文**，保留。
pub fn strip_module_tags(text: &str) -> String {
    const KEEP: &[&str] = &["[端口]", "[投屏]", "[主界面]", "[刷机记录]", "[快捷指令]"];
    let mut out = text.trim().to_string();
    loop {
        let Some(start) = out.find('[') else { break };
        // 只处理行首的标签，正文中间的方括号（如路径）不动。
        if start != 0 {
            break;
        }
        let Some(end) = out.find(']') else { break };
        let tag = &out[..=end];
        if KEEP.contains(&tag) {
            break;
        }
        out = out[end + 1..].trim_start().to_string();
    }
    out
}

/// 界面日志里各种命令 → 日常说法。
///
/// 比 actION_NAME 覆盖得更全：这里的命令来自菜单/按钮回调，包含 MTK、FB 等
/// 专用链路以及选择文件之类的辅助动作，目标只有一个——让普通用户一眼知道
/// 「刚才做了什么」。
const FRIENDLY_COMMANDS: &[(&str, &str)] = &[
    ("m:connect-read-gpt", "读取分区表"),
    ("m:read-gpt-file", "读取分区表文件"),
    ("m:write-gpt", "写入分区表"),
    ("m:storage-info", "读取存储信息"),
    ("m:chip-info", "读取存储芯片信息"),
    ("m:edl-info", "读取设备信息"),
    ("m:reboot-system", "重启到系统"),
    ("m:reboot-edl", "重启到 EDL 刷机模式"),
    ("m:reboot-recovery", "重启到 Recovery 模式"),
    ("m:reboot-fastboot", "重启到 Fastboot 模式"),
    ("m:reboot-fastbootd", "重启到 FastbootD 模式"),
    ("m:mtk-read-table", "读取 MTK 分区表"),
    ("m:mtk-read-partition", "读取 MTK 分区"),
    ("m:mtk-erase-selected", "擦除所选 MTK 分区"),
    ("m:mtk-flash", "刷写 MTK 固件"),
    ("m:mtk-scan", "检测 MTK 端口"),
    ("m:mtk-da-info", "读取 MTK 引导信息"),
    ("m:mtk-gpt-parse", "解析 MTK 分区表"),
    ("m:mtk-bootctrl", "读取 A/B 槽位"),
    ("m:mtk-seccfg", "读取安全配置"),
    ("m:mtk-rpmb", "读取 RPMB 状态"),
    ("m:fb-read-partitions", "读取分区信息"),
    ("m:fb-parse-script", "解析小米线刷包"),
    ("m:fb-erase-selected", "擦除所选分区"),
    ("m:fb-flash-package", "刷入小米线刷包"),
    ("m:read-partition", "读取分区"),
    ("m:repair-fbd", "修复 FastbootD"),
    ("m:flash-package", "刷入分区"),
    ("m:erase-part", "擦除分区"),
    ("m:repair-op", "修复 OPPO 底层"),
    ("m:scan-ports", "扫描端口"),
    ("m:clear-log", "清空操作日志"),
    ("m:export-log", "导出操作日志"),
    ("m:adb-devices", "检测 ADB 设备"),
    ("m:fastboot-devices", "检测 Fastboot 设备"),
    ("m:device-info", "读取设备信息"),
    ("m:tools-check", "检查工具是否齐全"),
    ("m:factory-reset", "恢复出厂设置"),
    ("m:mi-factory-reset", "小米助手恢复出厂设置"),
    ("m:oem-unlock", "开启 OEM 解锁"),
    ("m:baseband-backup", "备份基带分区"),
    ("m:check-bcb", "检查启动残留"),
    ("m:clear-bcb", "清除启动残留"),
    ("m:format-disk", "格式化磁盘（保留分区表）"),
    ("m:erase-lun", "整盘清零（含分区表）"),
    ("m:sample-verify", "抽样校验分区"),
    ("m:edl-reboot", "让设备重启"),
    ("m:edl-reboot-system", "让设备重启进入系统"),
    ("m:edl-reboot-recovery", "让设备重启进入 Recovery"),
    ("m:edl-reboot-fastbootd", "让设备重启进入 FastbootD"),
    ("edl-reboot-system", "让设备重启进入系统"),
    ("edl-reboot-recovery", "让设备重启进入 Recovery"),
    ("edl-reboot-fastbootd", "让设备重启进入 FastbootD"),
    ("edl-reboot", "让设备重启"),
    ("m:export-gpt-csv", "导出分区表（CSV）"),
    ("m:export-gpt-txt", "导出分区表（TXT）"),
    ("m:kick-edl-mi", "小米设备一键进入 EDL"),
    ("m:kick-edl-lenovo", "联想/安卓设备一键进入 EDL"),
    ("m:kick-edl-oem", "免解锁进入 EDL"),
    ("m:fb-switch-slot", "切换 A/B 槽位"),
    ("m:fb-getvar-all", "读取全部 Fastboot 信息"),
    ("m:root-adb-enable", "开启 USB 调试"),
    ("m:root-diag-port", "开启高通诊断端口"),
    ("m:adb-mtp", "切换 USB 文件传输模式"),
    ("m:install-apk", "安装 APK"),
    ("m:scrcpy-start", "启动投屏"),
    ("m:scrcpy-stop", "停止投屏"),
    ("m:gen-ocdt", "生成 OCDT 文件"),
    ("ocdt generate", "生成 OCDT 文件"),
    ("ocdt pick-osig", "选择 OSIG 备份镜像"),
    ("m:confirm-pending", "等待再次确认危险操作"),
    ("m:shortcut-list", "查看快捷指令"),
    ("edl ports", "扫描端口"),
    ("edl read-gpt", "读取分区表"),
    ("edl storage-info", "读取存储信息"),
    ("adb devices", "查看已连接设备"),
    ("adb info-all", "读取设备信息"),
    ("fastboot devices", "查看 Fastboot 设备"),
    ("tools check", "检查工具是否齐全"),
    ("env check", "检测本机运行环境"),
    ("env report", "上报本机运行环境（匿名）"),
    ("sys devmgmt", "打开设备管理器"),
    ("sys pick-file", "选择文件"),
    ("sys pick-dir", "选择文件夹"),
    ("sys open-url", "打开网页"),
    ("history export", "导出刷机记录"),
    ("history clear", "清空刷机记录"),
    ("resource download", "下载资源"),
    ("scrcpy-stop", "停止投屏"),
    ("scrcpy", "启动投屏"),
];

/// 页面 key → 中文页面名（日志里的「打开页面：Logs」翻成「进入操作日志」）。
fn page_name(key: &str) -> &'static str {
    match key {
        "Logs" => "操作日志",
        "Feedback" => "问题反馈",
        "DeviceHome" => "设备首页",
        "AndroidTools" => "安卓工具箱",
        "ScreenMirror" => "屏幕镜像",
        "CommandConsole" => "命令终端",
        "FileTransfer" => "文件传输",
        "AppManager" => "应用管理",
        "EdlFlash" => "EDL 刷机",
        "FastbootFlash" => "Fastboot 刷机",
        "RecoveryFlash" => "Recovery 刷机",
        "VisualFlash" => "可视化刷机",
        "BatchFlash" => "批量刷机",
        "RootSu" => "Root 权限",
        "CloudDriver" => "云端驱动",
        "Payload" => "Payload 提取",
        "OnePlusFlash" => "一加刷机",
        "XiaomiFastboot" => "小米线刷",
        _ => "对应页面",
    }
}

/// 拆成「命令」与「结果」两段：`…：已保存` / `… · 已保存`。
fn split_result(text: &str) -> Option<(&str, &str)> {
    if let Some(pos) = text.rfind('：') {
        return Some((text[..pos].trim(), text[pos + 3..].trim()));
    }
    if let Some(pos) = text.rfind(" · ") {
        return Some((text[..pos].trim(), text[pos + 3..].trim()));
    }
    None
}

fn is_command_like(text: &str) -> bool {
    let t = text.trim();
    if t.starts_with("m:") {
        return true;
    }
    const HEADS: &[&str] = &["edl", "adb", "fastboot", "sys", "tools", "scrcpy", "history", "resource", "settings", "env"];
    HEADS.iter().any(|h| t == *h || t.starts_with(&format!("{h} ")))
}

fn command_action(command: &str) -> String {
    let cmd = command.trim();
    for (prefix, label) in FRIENDLY_COMMANDS {
        if cmd == *prefix || cmd.starts_with(&format!("{prefix} ")) {
            return (*label).to_string();
        }
    }
    if let Some(part) = write_target(cmd) {
        return format!("刷写 {part}");
    }
    if let Some(rest) = cmd.strip_prefix("m:unmapped:") {
        return format!("暂不支持的功能：{rest}");
    }
    let head = cmd.split_whitespace().next().unwrap_or("");
    match head {
        "edl" => "EDL 刷机操作".to_string(),
        "adb" => "ADB 操作".to_string(),
        "fastboot" => "Fastboot 操作".to_string(),
        "sys" => "系统操作".to_string(),
        _ => {
            let s = humanize(cmd);
            let s = s.strip_prefix("未接入的菜单项：").unwrap_or(&s);
            if s.trim().is_empty() { "执行操作".to_string() } else { s.trim().to_string() }
        }
    }
}

fn setting_action(key_value: &str) -> String {
    let mut it = key_value.trim().splitn(2, char::is_whitespace);
    let key = it.next().unwrap_or("");
    let value = it.next().unwrap_or("").trim();
    match key {
        "theme" => match value {
            "dark" => "切换为深色外观".to_string(),
            "light" => "切换为浅色外观".to_string(),
            _ => "切换界面外观".to_string(),
        },
        "accent" => {
            let name = match value {
                "blue" => "蓝色",
                "sky" => "天蓝色",
                "cyan" => "青色",
                "green" => "绿色",
                "lime" => "青柠绿",
                "teal" => "墨绿色",
                "indigo" => "靛蓝色",
                "purple" => "紫色",
                "orange" => "橙色",
                "amber" => "琥珀色",
                "rose" => "玫瑰红",
                "graphite" => "石墨灰",
                _ if value.starts_with('#') => "自定义颜色",
                _ => "新颜色",
            };
            format!("更换主题色为{name}")
        }
        "font" => {
            let name = match value {
                "modern" => "默认字体",
                "yahei" => "微软雅黑",
                "deng" => "等线",
                "simhei" => "黑体",
                "mono" => "等宽字体",
                _ => "新字体",
            };
            format!("更换界面字体为{name}")
        }
        "baud" => format!("调整 MTK 波特率为 {value}"),
        "compat" => {
            if value == "1" || value == "true" { "开启兼容模式".to_string() } else { "关闭兼容模式".to_string() }
        }
        "verify" => {
            if value == "off" { "关闭刷写后校验".to_string() } else { "开启刷写后校验".to_string() }
        }
        "env-check" => {
            if value == "1" || value == "true" { "开启环境检测".to_string() } else { "关闭环境检测".to_string() }
        }
        _ => "修改设置".to_string(),
    }
}

fn with_result(action: String, result: &str) -> String {
    let r = result.trim();
    if r.is_empty() {
        return action;
    }
    let friendly = match r {
        "设置已保存" | "已保存" => "已保存".to_string(),
        "OK" | "OKAY" | "成功" | "完成" | "已完成" | "已提交" => "成功".to_string(),
        _ => {
            let h = humanize(r);
            if let Some(rest) = h.strip_prefix("OK") {
                format!("成功{rest}")
            } else if let Some(rest) = h.strip_prefix("OKAY") {
                format!("成功{rest}")
            } else {
                h
            }
        }
    };
    let friendly = friendly
        .replace("（未执行，测试版占位）", "（暂未开放）")
        .replace("（测试版占位）", "（暂未开放）")
        .replace("开始执行（后台线程）", "正在开始…")
        .replace("后台执行中…", "正在处理…");
    format!("{action}：{friendly}")
}

/// 把一条即将显示在界面上的操作日志翻成普通人能看懂的话。
///
/// 与 `humanize` 的区别：`humanize` 只换术语，保留「[Workbench] m:xxx：yyy」
/// 这种内部格式；`friendly_line` 进一步把整行改写成「读取分区表：成功」
/// 这类主谓清楚的句子，并去掉开发用的方括号标签。
pub fn friendly_line(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    if s.is_empty() {
        return s;
    }
    // 启动欢迎语
    if s.starts_with("Kun Client") {
        let rest = s.trim_start_matches("Kun Client").trim();
        return format!("欢迎使用 KunClient {rest}");
    }
    // 行首结果符号 → 只保留正文（结果已经由行首的「成功/失败」标记表达）
    if let Some(rest) = s.strip_prefix('✗') {
        return humanize(rest.trim());
    }
    if let Some(rest) = s.strip_prefix('✓') {
        return humanize(rest.trim());
    }
    if let Some(rest) = s.strip_prefix('⚠') {
        return format!("注意：{}", humanize(rest.trim()));
    }
    // 中文方括号标签（旧日志格式）也去掉，正文自带动作说明
    for tag in ["[主界面]", "[设置]", "[端口]", "[投屏]", "[刷机记录]", "[快捷指令]", "[MTK 刷写]", "[读取分区表]"] {
        if let Some(rest) = s.strip_prefix(tag) {
            s = rest.trim_start().to_string();
        }
    }
    // 英文 [Workbench] / [Settings] 等开发标签：统一剥掉
    loop {
        if let Some(rest) = s.strip_prefix('[') {
            if let Some(end) = rest.find(']') {
                let tag = &rest[..end];
                // 只有纯 ASCII 的模块名才当作内部标签剥掉；正文里的中文括号内容保留
                if tag.chars().all(|c| c.is_ascii() || c == ' ' || c == '_' || c == '-') {
                    s = rest[end + 1..].trim_start().to_string();
                    continue;
                }
            }
        }
        break;
    }
    if let Some(page) = s.strip_prefix("打开页面：") {
        return format!("进入{}", page_name(page.trim()));
    }
    let s = match s.as_str() {
        "角色及个人资料已刷新" => "账号信息已更新".to_string(),
        "角色暂用登录响应；个人资料刷新失败，稍后可重试" => "账号信息暂时没有刷新成功，稍后会自动重试".to_string(),
        _ => s,
    };
    // 特殊且固定的几类文案（云端下载/更新、登录）单独翻，避免被「命令：结果」拆坏
    if s.contains("云端更新") {
        return s
            .replace("云端更新", "软件更新")
            .replace("开始（签名清单 → 分段下载 → 双层验签 → 安装）", "正在检查并安装…")
            .replace("开始", "正在检查并安装…");
    }
    if let Some(kind) = s.strip_prefix("云端下载资源：") {
        return format!("下载所需资源：{kind}");
    }
    if s.starts_with("登录账户") {
        let after = s.rsplit('：').next().unwrap_or("").trim();
        return if s.contains("失败") {
            format!("登录失败：{}", humanize(after))
        } else {
            format!("登录：{}", humanize(after))
        };
    }
    // 「[模块] 命令：状态里又带一遍动作名：原因」这种三层格式：
    // 比如 m:edl-reboot-recovery：Firehose 重启到 Recovery：缺少引导。
    // 把开头的命令翻成人话，并去掉重复的动作名，只留最终结果。
    if let Some((head, rest)) = s.split_once('：') {
        let known = head.starts_with("m:")
            || FRIENDLY_COMMANDS
                .iter()
                .any(|(prefix, _)| head.trim() == *prefix || head.trim().starts_with(&format!("{prefix} ")));
        if known {
            let action = command_action(head.trim());
            let rest_plain = humanize(rest.trim());
            let dup = format!("{action}：");
            let result = rest_plain.strip_prefix(&dup).unwrap_or(&rest_plain);
            return with_result(action, result);
        }
    }
    // 设置 / 命令 + 结果
    if let Some((cmd, result)) = split_result(&s) {
        if let Some(rest) = cmd.strip_prefix("settings set ") {
            return with_result(setting_action(rest), result);
        }
        if is_command_like(cmd) {
            return with_result(command_action(cmd), result);
        }
        // 已经是人话的「xxx：yyy」：只把结果里的术语换掉
        let friendly_result = match result.trim() {
            "OK" | "OKAY" | "成功" | "完成" | "已完成" | "已提交" => "成功".to_string(),
            "设置已保存" | "已保存" => "已保存".to_string(),
            other => humanize(other),
        };
        return format!("{}：{}", humanize(cmd), friendly_result);
    }
    if let Some(rest) = s.strip_prefix("settings set ") {
        return setting_action(rest);
    }
    if is_command_like(&s) {
        return command_action(&s);
    }
    let out = humanize(&s);
    out.replace("（未执行，测试版占位）", "（暂未开放）")
        .replace("：开始执行（后台线程）", "：正在开始…")
        .replace("：后台执行中…", "：正在处理…")
        .replace("云端更新：开始（签名清单 → 分段下载 → 双层验签 → 安装）", "正在检查并安装更新…")
        .replace("云端更新：", "软件更新：")
        .replace("rawprogram*.xml", "刷机配置文件")
        .replace("rawprogram XML", "刷机配置文件")
        .replace("XML 资料解析失败", "刷机配置文件解析失败")
        .replace("已选择引导：", "已选择引导文件：")
        .replace("自动识别引导：", "自动识别引导文件：")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_terms_become_plain_words() {
        assert_eq!(
            humanize("Sahara 版本 3，发送 Hello Response"),
            "引导版本 3，发送 Hello Response"
        );
        assert_eq!(humanize("Firehose 已配置"), "刷机通道已就绪");
        assert_eq!(humanize("LUN 0 读取失败"), "分区组 0 读取失败");
        assert_eq!(
            humanize("等待 Firehose 就绪（NOP 探测）…"),
            "等待刷机通道就绪（NOP 探测）…"
        );
    }

    #[test]
    fn internal_command_prefix_is_removed() {
        assert_eq!(humanize("m:connect-read-gpt"), "读取分区表");
        assert_eq!(humanize("[Workbench] m:reboot-system"), "[主界面] 重启到系统");
        assert_eq!(humanize("m:unmapped:某某项"), "未接入的菜单项：某某项");
    }

    #[test]
    fn leading_marks_become_words() {
        assert_eq!(humanize("  ✗ 请先在左侧选择固件包目录"), "失败：请先在左侧选择固件包目录");
        assert_eq!(humanize("  ✓ 完成"), "完成：完成");
    }

    #[test]
    fn already_plain_text_is_untouched() {
        let s = "正在写入 boot 分区";
        assert_eq!(humanize(s), s);
    }

    #[test]
    fn empty_input_stays_empty() {
        assert_eq!(humanize(""), "");
        assert_eq!(humanize("   "), "");
    }

    #[test]
    fn action_names_read_like_plain_chinese() {
        assert_eq!(action_name("m:reboot-edl"), "重启到刷机模式");
        assert_eq!(action_name("m:reboot-system"), "重启到系统");
        assert_eq!(action_name("m:connect-read-gpt"), "读取分区表");
        // 带参数也要认出来
        assert_eq!(action_name("m:mtk-flash --scatter x"), "MTK 刷写");
    }

    #[test]
    fn write_actions_include_partition_name() {
        assert_eq!(action_name("edl write boot"), "刷写 boot");
        assert_eq!(action_name("edl write --port COM3 boot"), "刷写 boot");
        assert_eq!(action_name("erase userdata"), "刷写 userdata");
    }

    #[test]
    fn partition_summary_says_no_data_when_empty() {
        assert_eq!(partition_table_summary(&[]), "分区无数据");
        assert_eq!(partition_table_summary(&[(0, 0), (1, 0)]), "分区无数据");
    }

    #[test]
    fn partition_summary_compresses_contiguous_luns() {
        // 用户要求的就是「LUN0-6」这种写法
        let rows: Vec<(u32, u32)> = (0..=6).map(|l| (l, 10)).collect();
        assert_eq!(partition_table_summary(&rows), "分区 LUN0-6：共 70 个分区");
    }

    #[test]
    fn partition_summary_single_lun() {
        assert_eq!(partition_table_summary(&[(0, 42)]), "分区 LUN0：42 个分区");
    }

    #[test]
    fn marks_follow_level() {
        assert_eq!(mark_for_level(1), Mark::Okay);
        assert_eq!(mark_for_level(3), Mark::Error);
        assert_eq!(mark_for_level(0), Mark::None);
        assert_eq!(mark_for_level(2), Mark::None);
    }

    #[test]
    fn failure_reason_collapses_chained_tool_failures() {
        // 真实出现过的长串（会撑成三行）
        let raw = "ADB 方式未成功，改试 Fastboot；Fastboot 方式超时：设备没有响应";
        assert_eq!(
            failure_reason(raw),
            "设备没有响应，请确认已连接并进入对应模式"
        );
    }

    #[test]
    fn failure_reason_keeps_short_text_intact() {
        assert_eq!(failure_reason("擦除失败：设备已断开"), "擦除失败：设备已断开");
    }

    #[test]
    fn unopenable_serial_port_gets_actionable_hint() {
        // 底层原文：「打开 COM1 失败：参数错误。」——复述它对用户没用
        assert_eq!(
            failure_reason("打开 COM1 失败：参数错误。"),
            "串口打不开，请换一个端口，或检查设备驱动是否装好"
        );
    }

    #[test]
    fn label_prefix_is_not_repeated() {
        // 实测出现过「读取分区表：取读分区表：失败」
        assert_eq!(dedupe_label("读取分区表", "读取分区表：失败"), "失败");
        assert_eq!(dedupe_label("读取分区表", "读取分区表：fail"), "fail");
        // 与 label 完全相同 → 留空（调用方只写动作名）
        assert_eq!(dedupe_label("读取分区表", "读取分区表"), "");
        // 不重复时原样保留
        assert_eq!(dedupe_label("读取分区表", "串口打不开"), "串口打不开");
    }

    #[test]
    fn module_tags_are_stripped_but_context_tags_kept() {
        // 无意义的分区标记 → 去掉
        assert_eq!(strip_module_tags("[MTK 刷写] 开始刷写"), "开始刷写");
        assert_eq!(strip_module_tags("[预检计划] 计划生成完成"), "计划生成完成");
        assert_eq!(strip_module_tags("[写回 GPT] 失败"), "失败");
        // 提供上下文的标签 → 保留
        assert_eq!(strip_module_tags("[端口] 发现 3 个串口"), "[端口] 发现 3 个串口");
        assert_eq!(strip_module_tags("[投屏] 已启动"), "[投屏] 已启动");
        // 正文中间/路径里的方括号不能误伤
        assert_eq!(strip_module_tags("写入 D:\\a[b]\\x.img"), "写入 D:\\a[b]\\x.img");
    }

    #[test]
    fn mtk_jargon_becomes_plain_words() {
        assert_eq!(
            humanize("请先选 DA 文件（MTK_AllInOne_DA.bin）"),
            "请先选择 MTK 引导文件（MTK 引导文件）"
        );
        assert!(humanize("读取 DA 信息").contains("引导信息"));
    }

    #[test]
    fn empty_status_is_pending_not_success() {
        // 🔴 回归：空状态曾被当成成功，导致 OKAY 与随后的 ERROR 自相矛盾。
        assert_eq!(outcome(false, ""), Outcome::Pending);
    }

    #[test]
    fn outcome_distinguishes_ok_failed_placeholder() {
        assert_eq!(outcome(false, "已读取 7 个分区"), Outcome::Ok);
        assert_eq!(
            outcome(true, "失败：打不开 COM1"),
            Outcome::Failed("失败：打不开 COM1".into())
        );
        // 仅靠 status 里的「失败」二字也能判出来
        assert!(matches!(outcome(false, "打开端口失败"), Outcome::Failed(_)));
        assert_eq!(outcome(false, "占位功能"), Outcome::Placeholder);
    }

    #[test]
    fn friendly_line_turns_commands_into_plain_chinese() {
        assert_eq!(
            friendly_line("[Workbench] m:connect-read-gpt：OK"),
            "读取分区表：成功"
        );
        assert_eq!(
            friendly_line("[Settings] settings set theme dark：设置已保存"),
            "切换为深色外观：已保存"
        );
        assert_eq!(
            friendly_line("[Settings] settings set accent orange：设置已保存"),
            "更换主题色为橙色：已保存"
        );
        assert_eq!(
            friendly_line("[Workbench] m:mtk-read-table：开始执行（后台线程）"),
            "读取 MTK 分区表：正在开始…"
        );
        assert_eq!(
            friendly_line("[Workbench] m:reboot-system：后台执行中…"),
            "重启到系统：正在处理…"
        );
        assert_eq!(friendly_line("打开页面：Logs"), "进入操作日志");
        assert_eq!(
            friendly_line("Kun Client Beta 1.0.0 · by 小坤ovo"),
            "欢迎使用 KunClient Beta 1.0.0 · by 小坤ovo"
        );
        assert_eq!(
            friendly_line("[Workbench] m:reboot-system：OK（未执行，测试版占位）"),
            "重启到系统：成功（暂未开放）"
        );
        assert_eq!(
            friendly_line("[Workbench] m:edl-reboot-recovery：Firehose 重启到 Recovery：缺少引导"),
            "让设备重启进入 Recovery：缺少引导"
        );
        assert_eq!(
            friendly_line("[Workbench] edl-reboot-recovery：Firehose 重启到 Recovery：缺少引导"),
            "让设备重启进入 Recovery：缺少引导"
        );
    }
}
