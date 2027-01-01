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
    ("Sahara 多镜像引导清单", "引导文件"),
    ("Sahara 多镜像传输完成", "引导文件传输完成"),
    ("Sahara 多镜像传输", "引导文件传输"),
    ("Sahara 握手", "连接设备"),
    ("Sahara 设备信息", "设备信息"),
    ("Sahara 版本", "引导版本"),
    ("Sahara 引导流程", "引导流程"),
    ("Sahara 唤醒", "尝试重新连接设备"),
    ("Sahara 请求镜像", "正在发送引导文件"),
    ("Sahara 镜像", "引导文件"),
    ("Sahara 已结束", "引导阶段结束"),
    ("处于 Sahara 模式", "处于设备引导模式"),
    ("Sahara 模式", "设备引导模式"),
    ("Sahara", "设备引导"),
    ("Programmer 传输完成", "引导文件传输完成"),
    ("Programmer", "引导文件"),
    ("等待 Firehose ACK 超时", "等待设备应答超时"),
    ("等待 Firehose 就绪", "等待刷机通道就绪"),
    ("等待 Firehose", "等待刷机通道"),
    ("Firehose 重启到系统", "让设备重启进入系统"),
    ("Firehose 重启到 Recovery", "让设备重启进入 Recovery"),
    ("Firehose 重启到 FastbootD", "让设备重启进入 FastbootD"),
    ("Firehose 存储已配置", "设备存储已就绪"),
    ("Firehose 存储已就绪", "设备存储已就绪"),
    ("Firehose 存储尚未就绪", "设备存储尚未就绪"),
    ("不在 Firehose 模式", "不在刷机通道模式"),
    ("Firehose 模式", "刷机通道模式"),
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
    ("READ_DATA", "读取引导数据"),
    ("分区 LUN", "分区组 "),
    ("LUN0 容量", "存储容量"),
    ("逐 LUN", "逐个分区组"),
    ("LUN", "分区组"),
    ("字库：", "存储芯片："),
    ("loader 未返回", "设备未返回"),
    ("BCB 残留", "启动残留"),
    ("BCB", "启动残留"),
    ("super 解析失败（继续试物理分区）", "动态分区解析失败，改为读取系统分区"),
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
    ("m:call-owner", "呼叫机主"),
    ("m:connect-read-gpt", "读取分区表"),
    ("m:read-gpt-file", "读取分区表文件"),
    ("m:write-gpt", "写入分区表"),
    ("m:storage-info", "读取存储信息"),
    ("m:chip-info", "读取存储芯片信息"),
    ("m:adb-storage-brand", "用 ADB 读取字库牌子"),
    ("m:edl-info", "读取设备信息"),
    ("m:reboot-system", "重启到系统"),
    ("m:reboot-edl", "重启到刷机模式"),
    ("m:reboot-recovery", "重启到恢复模式"),
    ("m:reboot-fastboot", "重启到引导模式"),
    ("m:reboot-fastbootd", "重启到快速引导模式"),
    ("m:mtk-flash", "MTK 刷写"),
    ("m:mtk-scan", "检测 MTK 设备"),
    ("m:mtk-da-info", "读取 MTK 引导信息"),
    ("m:mtk-read-table", "读取 MTK 分区表"),
    ("m:mtk-read-gpt", "从设备读分区表"),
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
    // ── 固件包 / 分区表 / 串口术语（普通用户只需要知道「分区表文件」「刷机配置文件」）──
    ("scatter 配置文件", "分区表文件"),
    ("scatter 文件", "分区表文件"),
    ("scatter.xml", "分区表文件"),
    ("scatter.txt", "分区表文件"),
    ("scatter*.txt", "分区表文件"),
    ("scatter", "分区表文件"),
    ("preloader", "预引导文件"),
    ("Preloader", "预引导文件"),
    ("9008 状态", "9008 刷机模式"),
    ("9008 端口", "9008 刷机端口"),
    ("EMI（DRAM 参数）", "内存参数"),
    ("DRAM 参数", "内存参数"),
    ("rawprogram*.xml", "刷机配置文件"),
    ("rawprogram XML", "刷机配置文件"),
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
/// 命令 → 面向用户的动作名（供刷机记录 operation 字段使用）。
pub fn operation_name(command: &str) -> String {
    command_action(command)
}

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
    ("m:call-owner", "呼叫机主"),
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
    ("m:adb-storage-brand", "用 ADB 读取字库牌子"),
    ("m:mtk-flash", "MTK 刷写"),
    ("m:mtk-scan", "检测 MTK 设备"),
    ("m:mtk-read-table", "读取 MTK 分区表"),
    ("m:mtk-read-gpt", "从设备读分区表"),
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
    // 最简单常见的一类：根本没枚举到串口。
    if s.contains("未发现可用串口") || s.contains("没发现串口") || s.contains("没有发现串口") {
        return "没有发现串口，请让手机进入 9008 刷机模式并确认驱动已装好".to_string();
    }
    // 所有链路都指向「设备没连上」时，统一成一句最有用的话。
    let no_device = s.contains("设备没有响应")
        || s.contains("未探测到")
        || s.contains("未找到设备")
        || s.contains("没有可用的设备");
    if no_device {
        return "设备没有响应，请确认已连接并进入对应模式".to_string();
    }
    // 引导/连接阶段没回应：统一给一句可操作的话（不出现 Hello / NOP 等协议词）
    if s.contains("Hello") || s.contains("NOP 超时") || s.contains("会话未响应") || s.contains("未能连接设备") {
        return "手机没有响应：请确认已进入 9008 刷机模式，必要时重启手机后再试".to_string();
    }
    if s.contains("还没有分区表") || s.contains("请先读分区表") {
        return "还没有读取分区表，请先读分区表".to_string();
    }
    if s.contains("未选择分区") {
        return "还没有选择分区".to_string();
    }
    // 串口打不开是最常见的失败：给可操作的建议，而不是复述「参数错误」。
    // 但要把底层原因（「请求的资源在使用中」/「拒绝访问」/「找不到指定的文件」）
    // 以括号形式带上 —— 2026-12-20「检查 BCB 残留 / 读取 GPT 文件 串口打不开」时，
    // 原来只剩一句笼统的提示，分不清是端口被占还是驱动/端口不对。
    if s.contains("打开") && s.contains("失败") && (s.contains("COM") || s.contains("串口")) {
        let detail = s
            .split_once("失败：")
            .and_then(|(_, rest)| rest.split(['；', ';']).next())
            .map(str::trim)
            .unwrap_or("");
        if detail.is_empty() {
            return "串口打不开，请换一个端口，或检查设备驱动是否装好".to_string();
        }
        return format!("串口打不开（{detail}），请换一个端口，或检查设备驱动是否装好");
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

/// `VIP READ / VIP PROGRAM：…` 身份日志 → 普通人看得懂的一句。
///
/// 原文里的 `label=PrimaryGPT，filename=gpt_main0.bin` 是 VIP 签名表里的内部条目名，
/// 用户看到只是一串英文。按含义翻：
///   - 主分区表 → 「正在读取分区表（分区组 0）…」
///   - 备份分区表 → 「正在写入分区表备份（分区组 0）…」
///   - 普通分区 → 「正在写入 boot 分区…」
///   - 无身份 / 回退重试 → 「正在读取分区数据…」「正在换一种方式重试…」
fn vip_identity_plain(action: &str, rest: &str) -> String {
    let rest = rest.trim();
    if rest.contains("继续尝试") {
        return "正在换一种方式重试…".to_string();
    }
    let label = rest
        .split("label=")
        .nth(1)
        .and_then(|tail| tail.split('，').next())
        .map(str::trim)
        .unwrap_or("");
    if label.is_empty() {
        return format!("正在{action}分区数据…");
    }
    // gpt_main0.bin / gpt_backup0.bin 末尾的数字 = 分区组（LUN）号。
    let gpt_lun = rest
        .split("filename=")
        .nth(1)
        .and_then(|tail| tail.split('.').next())
        .map(str::trim)
        .and_then(|stem| stem.strip_prefix("gpt_main").or_else(|| stem.strip_prefix("gpt_backup")))
        .and_then(|digits| digits.parse::<u32>().ok());
    if label.eq_ignore_ascii_case("PrimaryGPT") {
        return match gpt_lun {
            Some(lun) => format!("正在{action}分区表（分区组 {lun}）…"),
            None => format!("正在{action}分区表…"),
        };
    }
    if label.eq_ignore_ascii_case("BackupGPT") {
        return match gpt_lun {
            Some(lun) => format!("正在{action}分区表备份（分区组 {lun}）…"),
            None => format!("正在{action}分区表备份…"),
        };
    }
    format!("正在{action} {label} 分区…")
}

/// 协议层整句 → 普通用户能懂的短句。
///
/// 术语表只能逐词替换，拼出来常常是「引导版本 3，发送 Hello Response」「刷机通道
/// 已配置，分包大小 1024 KiB」这种半英半中、带协议细节的行话。用户反馈
/// 「发送引导还有读取到分区表很多没改」就是这类行——它们不该靠换词，
/// 而要整句重写成「正在做什么 / 做完了 / 设备型号」。
///
/// 只在展示层使用（不改协议层源码与导出原文）；匹配不到返回 `None`，走术语表兜底。
fn rewrite_protocol_sentence(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }

    // ── 发送引导（Sahara）──────────────────────────────────────────
    if s.starts_with("等待 Sahara Hello 数据包") {
        return Some("正在等待设备响应…".to_string());
    }
    if s.starts_with("Sahara 版本 ") {
        if s.contains("跳过命令态查询") || s.contains("直接进入多镜像传输") {
            return Some("正在发送引导文件…".to_string());
        }
        if s.contains("命令查询未返回身份字段") {
            return Some("设备暂未返回型号信息，稍后自动补全".to_string());
        }
        if s.contains("发送 Hello Response") {
            return Some("正在连接设备…".to_string());
        }
        if s.contains("进入命令模式读取设备信息") {
            return Some("正在读取设备信息…".to_string());
        }
    }
    if let Some(rest) = s.strip_prefix("Sahara 设备信息：版本 ") {
        // 原始格式：版本 {version}，{brand}，{model}，ID {identity}
        let parts: Vec<&str> = rest.split('，').collect();
        if parts.len() >= 3 {
            let brand = parts[1].trim();
            let model = parts[2].trim();
            let name = match (brand.is_empty(), model.is_empty()) {
                (false, false) => format!("{brand} {model}"),
                (true, false) => model.to_string(),
                (false, true) => brand.to_string(),
                _ => String::new(),
            };
            let name = name.trim();
            if !name.is_empty() && name != "Qualcomm" {
                return Some(format!("已识别设备：{name}"));
            }
        }
        return Some("已识别设备信息".to_string());
    }
    if s.starts_with("Sahara 第 ") && s.ends_with("阶段传输完成") {
        let stage = s
            .trim_start_matches("Sahara 第 ")
            .trim_end_matches("阶段传输完成")
            .trim();
        if !stage.is_empty() {
            return Some(format!("引导文件第 {stage} 部分发送完成"));
        }
    }
    if let Some(rest) = s.strip_prefix("Sahara 进入第 ") {
        if s.contains("继续等待引导镜像") {
            if let Some(stage) = rest.split([' ', '（']).next() {
                return Some(format!("正在发送引导文件（第 {stage} 部分）…"));
            }
        }
    }
    if s.starts_with("Sahara 未进入第 ") && s.contains("按引导已结束处理") {
        return Some("引导文件发送完成".to_string());
    }
    if s.starts_with("Sahara 设备信息读取未完整完成") {
        return Some("设备信息读取不完整，继续发送引导文件…".to_string());
    }
    if s.starts_with("注意：Sahara 已结束") {
        return Some("注意：引导文件可能和机型不匹配，若接下来设备没有响应，请核对引导文件".to_string());
    }
    if s.starts_with("检测到已完成的 Programmer 传输") || s == "Sahara 多镜像传输完成" {
        return Some("引导文件发送完成".to_string());
    }
    if let Some(rest) = s
        .strip_prefix("Programmer 传输失败，Sahara 状态：")
        .or_else(|| s.strip_prefix("Sahara 多镜像传输失败，状态："))
    {
        // 形如：
        //   41 / 0x29 SAHARA_NAK_0x29（新版 BootROM 拒绝了这份引导文件）
        //   （设备：SM8650 (Snapdragon 8 Gen 3)；当前引导：prog_firehose_ddr.elf）。<下一步建议>
        let head = rest.split('（').next().unwrap_or(rest).trim();
        let device = rest
            .split("（设备：")
            .nth(1)
            .and_then(|tail| tail.split('）').next())
            .map(str::trim)
            .filter(|v| !v.is_empty());
        let hint = rest.split("）。").nth(1).map(str::trim).unwrap_or("");
        let mut out = format!("引导文件被设备拒绝（Sahara 状态 {head}）");
        if let Some(detail) = device {
            out.push_str(&format!("：{detail}"));
        }
        if hint.is_empty() {
            out.push_str("。请重新进入 9008 后重试，或换与机型匹配的引导文件");
        } else {
            out.push('。');
            out.push_str(hint);
        }
        return Some(out);
    }
    if s.starts_with("Sahara 多镜像传输失败") {
        return Some("引导文件发送失败，请重新进入刷机模式后再试".to_string());
    }
    if s == "Programmer 传输完成" {
        return Some("引导文件发送完成".to_string());
    }
    if s.starts_with("Programmer（镜像 ") && s.contains("已发送") {
        return Some("引导文件已发送，正在等待设备就绪…".to_string());
    }
    if s.starts_with("Sahara 握手失败") {
        return Some(
            "设备暂时没有响应，正在尝试直接接管；如果仍失败，请长按电源键重启手机后重新进入刷机模式"
                .to_string(),
        );
    }
    if s.starts_with("引导文件传输中断") {
        return Some(
            "发送引导文件时中断：请长按电源键重启手机，重新进入刷机模式后再试".to_string(),
        );
    }

    // ── 连接 / 通道配置（Firehose configure）───────────────────────
    if s.starts_with("检测设备当前通信状态") {
        return Some("正在连接设备…".to_string());
    }
    if s.starts_with("状态检测：") {
        if s.contains("处于 Sahara 模式") {
            return Some("设备已连接，正在发送引导文件…".to_string());
        }
        if s.contains("Programmer 已传输") {
            return Some("引导文件已发送，正在连接设备…".to_string());
        }
        if s.contains("VIP 会话已认证") {
            return Some("设备已连接（VIP 会话）".to_string());
        }
        if s.contains("存储尚未就绪") {
            return Some("设备已连接，正在准备存储…".to_string());
        }
        if s.contains("处于 Firehose 模式") {
            return Some("设备已连接".to_string());
        }
    }
    if s.starts_with("Configure 未完成（") || s.starts_with("configure 未完成（") {
        if s.contains("重新枚举") || s.contains("重开端口") {
            return Some("设备正在重启，正在自动重新连接…".to_string());
        }
        return Some("连接通道失败，正在自动重试…".to_string());
    }
    if s.starts_with("重连成功：") {
        return Some("已重新连接设备，存储已就绪".to_string());
    }
    if s.starts_with("串口已重开：") {
        return Some("已重新连接设备".to_string());
    }
    if s.starts_with("Firehose 探测未响应") {
        return Some("设备未响应，正在改用引导方式连接…".to_string());
    }
    if s.starts_with("等待 Firehose 就绪") {
        return Some("正在连接设备…".to_string());
    }
    if s.starts_with("Firehose 已就绪（第") {
        return Some("设备已响应".to_string());
    }
    if s.starts_with("Firehose 已配置") {
        return Some("设备已连接".to_string());
    }
    if s.starts_with("configure 未通过") || s.starts_with("Configure 未通过") {
        return Some("连接参数不匹配，正在自动重试…".to_string());
    }
    if s.starts_with("getstorageinfo 失败") {
        return Some("读取存储信息超时，正在重试一次…".to_string());
    }
    if s.starts_with("Firehose 存储已配置") {
        return Some("存储已就绪".to_string());
    }
    if s.starts_with("Firehose 存储尚未就绪") {
        return Some("正在准备存储…".to_string());
    }

    // ── OPPO VIP 签名会话 ────────────────────────────────────────
    if s.starts_with("已接管现有 OPPO VIP") {
        return Some("已连接设备（VIP 会话）".to_string());
    }
    if s.starts_with("VIP Digest 元数据已解析") {
        return Some("已读取 VIP 签名信息".to_string());
    }
    if let Some(step) = s.strip_prefix("OPPO VIP ") {
        if let Some((n, _)) = step.split_once('：') {
            let n = n.trim();
            if !n.is_empty() {
                return Some(format!("正在验证 VIP 签名（{n}）…"));
            }
        }
    }
    if s == "OPPO VIP 原生协议初始化完成" {
        return Some("VIP 签名验证通过".to_string());
    }
    if s.starts_with("VIP Configure 被拒") {
        return Some("连接参数不匹配，正在自动重试…".to_string());
    }
    if s.starts_with("等待 Programmer 请求 VIP Partition Info") {
        return Some("正在与设备握手…".to_string());
    }
    if s.starts_with("VIP 请求窗口内未见 Partition Info") {
        return Some("正在发送 VIP 签名信息…".to_string());
    }
    if s.starts_with("原生 VIP RAW：") {
        return Some("正在发送 VIP 签名文件…".to_string());
    }
    // ── VIP 身份回退链日志：`label=…，filename=…` 是协议内部字段，翻成普通人看得懂的话 ──
    // 原句形如 `VIP READ：label=PrimaryGPT，filename=gpt_main0.bin`（读分区表时每个分区组一条），
    // `VIP PROGRAM：label=boot_a，filename=boot.img`（写分区时）。
    if let Some(rest) = s.strip_prefix("VIP READ：") {
        return Some(vip_identity_plain("读取", rest));
    }
    if let Some(rest) = s.strip_prefix("VIP PROGRAM：") {
        return Some(vip_identity_plain("写入", rest));
    }

    // ── 小米兼容签名 ──────────────────────────────────────────────
    if s.starts_with("小米签名：") {
        if s.contains("尝试内置兼容签名") {
            let count = s.rsplit_once('#').map(|(_, tail)| tail.trim()).unwrap_or("");
            return Some(if count.is_empty() {
                "正在尝试兼容签名…".to_string()
            } else {
                format!("正在尝试兼容签名（{count}）…")
            });
        }
        if s.contains("被接受") || s.contains("设备确认已认证") {
            return Some("设备已接受签名".to_string());
        }
        if s.contains("未应答") {
            return Some("设备不需要额外签名，继续连接".to_string());
        }
        if s.contains("设备拒绝") {
            return Some("设备拒绝了签名".to_string());
        }
        if s.contains("个内置签名未通过") {
            // `小米签名：第 2/5 个内置签名未通过（…），继续尝试下一个`
            let progress = s
                .split_once("第 ")
                .and_then(|(_, tail)| tail.split_whitespace().next())
                .unwrap_or("");
            return Some(if progress.is_empty() {
                "兼容签名未通过，继续尝试下一个".to_string()
            } else {
                format!("兼容签名 {progress} 未通过，继续尝试下一个")
            });
        }
        if s.contains("全部未通过") {
            return Some("内置兼容签名全部未通过".to_string());
        }
        if s.contains("验证失败") || s.contains("尝试中断") {
            return Some("内置签名没有通过".to_string());
        }
        return Some("正在验证签名…".to_string());
    }

    // ── 读取分区表汇总 ────────────────────────────────────────────
    if s.starts_with("分区 LUN") && s.contains("：") && s.contains("个分区") {
        let tail = s.rsplit('：').next().unwrap_or("");
        let total: String = tail.chars().filter(|c| c.is_ascii_digit()).collect();
        if !total.is_empty() {
            return Some(format!("共读取到 {total} 个分区"));
        }
    }

    // ── 其它维护动作里仍会出现在日志面板的协议句 ─────────────────────
    if s.starts_with("发送 Firehose 重启命令") {
        return Some("正在让设备重启…".to_string());
    }
    if s.starts_with("Firehose Power 命令已提交") {
        return Some("重启指令已发送，等待设备重启…".to_string());
    }
    if s.starts_with("RAW 写完成") {
        return Some("写入完成".to_string());
    }
    if s.starts_with("RAW 读取完") {
        return Some("读取完成".to_string());
    }
    if s.starts_with("开始擦除 LUN") {
        return Some("正在擦除数据…".to_string());
    }
    if s.starts_with("擦除范围将分") {
        return Some("正在分步擦除…".to_string());
    }
    if s.starts_with("擦除回读校验通过") {
        return Some("擦除完成，已校验".to_string());
    }
    if s.starts_with("擦除第 ") && s.contains("被设备拒绝") {
        return Some("设备拒绝了擦除操作".to_string());
    }
    if s.contains("擦除回读校验未通过") {
        return Some("擦除没有生效，请重新操作".to_string());
    }
    if s.starts_with("GPT 修复成功") {
        return Some("分区表修复成功".to_string());
    }
    if s.starts_with("fixgpt 尝试失败") {
        return Some("分区表修复失败，正在重试…".to_string());
    }
    if s.starts_with("设备未按时返回 ACK") {
        return Some("设备没有及时回应，重启指令已发送".to_string());
    }
    if s == "已提交重启（未收到 ACK）" {
        return Some("已请求重启（设备未回应）".to_string());
    }
    if s.starts_with("发现 ") && s.contains("个 rawprogram XML") {
        let n: String = s
            .trim_start_matches("发现 ")
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if !n.is_empty() {
            return Some(format!("已找到 {n} 个刷机配置文件"));
        }
    }
    None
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

    // 协议层的整句日志先重写成普通句子，再走术语表兜底。
    if let Some(plain) = rewrite_protocol_sentence(&out) {
        return plain;
    }

    // 「分区 LUN0-6」里 LUN 后面紧跟数字，整词边界规则匹配不到；
    // 先整体换成「分区组 0-6」，避免出现「分区 分区组0-6」这种半截翻译。
    if out.contains("分区 LUN") {
        out = out.replace("分区 LUN", "分区组 ");
    }
    for (from, to) in GLOSSARY {
        if out.contains(from) {
            out = replace_term(&out, from, to);
        }
    }
    // 连续空格收敛（多处删除会留下空档）。
    while out.contains("  ") {
        out = out.replace("  ", " ");
    }
    out = humanize_byte_counts(&out);
    out.trim().to_string()
}

/// 把「123371257856 字节」这类原始字节数换成「114.90 GB」——普通用户看不懂
/// 一长串字节数；小于 1 KB 的零头保持原样。
fn humanize_byte_counts(text: &str) -> String {
    const SUFFIX: &str = " 字节";
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find(SUFFIX) {
        let before = &rest[..pos];
        let digits_at = before
            .char_indices()
            .rev()
            .take_while(|(_, c)| c.is_ascii_digit())
            .last()
            .map(|(i, _)| i);
        let Some(start) = digits_at else {
            out.push_str(&rest[..pos + SUFFIX.len()]);
            rest = &rest[pos + SUFFIX.len()..];
            continue;
        };
        out.push_str(&rest[..start]);
        let number = &before[start..];
        match number.parse::<u64>() {
            Ok(bytes) if bytes >= 1024 => {
                const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
                let mut value = bytes as f64;
                let mut unit = 0usize;
                while value >= 1024.0 && unit < UNITS.len() - 1 {
                    value /= 1024.0;
                    unit += 1;
                }
                out.push_str(&format!("{value:.2} {}", UNITS[unit]));
            }
            _ => {
                out.push_str(number);
                out.push_str(SUFFIX);
            }
        }
        rest = &rest[pos + SUFFIX.len()..];
    }
    out.push_str(rest);
    out
}

fn is_ascii_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// 按「整词」替换术语：术语首/尾是 ASCII 字母数字或下划线时，要求相邻字符不是
/// ASCII 字母数字/下划线。
///
/// 反例（beta-19.13 真机日志踩过）：`DA → 引导文件` 直接把 `READ_DATA` 改成
/// `READ_引导文件TA` —— 必须在词边界上才替换。
fn replace_term(haystack: &str, from: &str, to: &str) -> String {
    if from.is_empty() || !haystack.contains(from) {
        return haystack.to_string();
    }
    let check_left = from.chars().next().map(is_ascii_word_char).unwrap_or(false);
    let check_right = from.chars().last().map(is_ascii_word_char).unwrap_or(false);
    let mut out = String::with_capacity(haystack.len());
    let mut cursor = 0usize;
    while let Some(rel) = haystack[cursor..].find(from) {
        let start = cursor + rel;
        let end = start + from.len();
        let left_ok = !check_left
            || haystack[..start]
                .chars()
                .next_back()
                .map(|c| !is_ascii_word_char(c))
                .unwrap_or(true);
        let right_ok = !check_right
            || haystack[end..]
                .chars()
                .next()
                .map(|c| !is_ascii_word_char(c))
                .unwrap_or(true);
        if left_ok && right_ok {
            out.push_str(&haystack[cursor..start]);
            out.push_str(to);
            cursor = end;
        } else {
            // 没落在词边界：原样放过这个字符继续往后找，避免死循环。
            let advance = haystack[start..]
                .chars()
                .next()
                .map(|c| c.len_utf8())
                .unwrap_or(1);
            out.push_str(&haystack[cursor..start + advance]);
            cursor = start + advance;
        }
    }
    out.push_str(&haystack[cursor..]);
    out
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
    ("m:adb-storage-brand", "用 ADB 读取字库牌子"),
    ("m:edl-info", "读取设备信息"),
    ("m:open-settings", "打开设置"),
    ("m:call-owner", "呼叫机主"),
    ("m:export-diag", "导出诊断包"),
    ("m:reboot-system", "重启到系统"),
    ("m:reboot-edl", "重启到 EDL 刷机模式"),
    ("m:reboot-recovery", "重启到 Recovery 模式"),
    ("m:reboot-fastboot", "重启到 Fastboot 模式"),
    ("m:reboot-fastbootd", "重启到 FastbootD 模式"),
    ("m:mtk-read-table", "读取 MTK 分区表"),
    ("m:mtk-read-gpt", "从设备读分区表"),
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
    ("m:fbd-parse-images", "解析 FastbootD 镜像目录"),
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
    ("m:one-click-root", "一键 ROOT"),
    ("m:root-adb-enable", "开启 USB 调试"),
    ("m:root-diag-port", "开启高通诊断端口"),
    ("m:adb-mtp", "切换 USB 文件传输模式"),
    ("m:install-apk", "安装 APK"),
    ("m:scrcpy-start", "启动投屏"),
    ("m:scrcpy-stop", "停止投屏"),
    ("cli mtk da", "读取 MTK 引导信息"),
    ("m:gen-ocdt", "生成 OCDT 文件"),
    ("m:verify-firmware", "固件校验（SHA-256）"),
    ("ocdt generate", "生成 OCDT 文件"),
    ("ocdt pick-osig", "选择 OCDT 备份镜像"),
    ("ocdt", "生成 OCDT 文件"),
    ("m:confirm-pending", "等待再次确认危险操作"),
    ("m:shortcut-list", "查看快捷指令"),
    ("edl ports", "扫描端口"),
    ("edl ping", "检测设备连接"),
    ("edl reset", "复位端口"),
    ("edl info", "读取设备信息"),
    ("edl read-gpt", "读取分区表"),
    ("edl read-version", "读取系统版本"),
    ("edl storage-info", "读取存储信息"),
    ("edl chip-info", "读取存储芯片信息"),
    ("edl flash", "刷入固件"),
    ("edl reboot", "让设备重启"),
    ("edl write-gpt", "写入分区表"),
    ("edl erase-part", "擦除分区"),
    ("edl format-disk", "格式化磁盘"),
    ("edl erase-lun", "整盘清零"),
    ("edl sample", "抽样校验分区"),
    ("edl", "EDL 刷机操作"),
    ("adb devices", "查看已连接设备"),
    ("adb storage-brand", "用 ADB 读取字库牌子"),
    ("adb info-all", "读取设备信息"),
    ("adb", "ADB 操作"),
    ("fastboot devices", "查看 Fastboot 设备"),
    ("fastboot getvar", "读取设备状态"),
    ("fastboot", "Fastboot 操作"),
    ("tools check", "检查工具是否齐全"),
    ("sys devmgmt", "打开设备管理器"),
    ("sys pick-file", "选择文件"),
    ("sys pick-dir", "选择文件夹"),
    ("sys open-url", "打开网页"),
    ("sys open-dir", "打开文件夹"),
    ("sys choose-loader", "选择引导文件"),
    ("sys", "系统操作"),
    ("history export", "导出刷机记录"),
    ("history clear", "清空刷机记录"),
    ("resource download", "下载资源"),
    ("logs upload", "上传日志"),
    ("env report", "上报环境信息"),
    ("update check", "检查更新"),
    ("update apply", "更新软件"),
    ("api update-check", "检查更新"),
    ("api firmware", "查看固件目录"),
    ("scrcpy-stop", "停止投屏"),
    ("scrcpy", "启动投屏"),
];

/// 页面 key → 中文页面名（日志里的「打开页面：Logs」翻成「进入操作日志」）。
fn page_name(key: &str) -> &'static str {
    match key {
        "Logs" => "操作日志",
        "Feedback" => "问题反馈",
        "DeviceHome" => "设备首页",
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
    const HEADS: &[&str] = &[
        "edl", "adb", "fastboot", "sys", "tools", "scrcpy", "history", "resource", "settings",
        "api", "logs", "env", "update", "ocdt", "cli",
    ];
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
        "api" => "查询服务器信息".to_string(),
        "logs" => "日志操作".to_string(),
        "env" => "上报环境信息".to_string(),
        "update" => "更新软件".to_string(),
        "ocdt" => "生成 OCDT 文件".to_string(),
        "cli" => "解析工具".to_string(),
        _ => {
            let s = humanize(cmd);
            let s = s.strip_prefix("未接入的菜单项：").unwrap_or(&s);
            let s = s.trim();
            // 兜底：全是英文标识符（开发内部命令名）时不要原样甩给用户
            if s.is_empty() || s.chars().all(|c| c.is_ascii()) {
                "执行操作".to_string()
            } else {
                s.to_string()
            }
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
                "festive" => "新岁红",
                "blue" => "蓝色",
                "pink" => "樱花粉",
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

/// 这条日志是否属于「普通用户不需要看到」的内部记录（直接丢弃）。
///
/// 两类：
///   1. 界面内部命令：切换模式时清空选择（`m:reset-selection`）和危险操作二次确认
///      （`m:confirm-pending`）只是交互状态，不是用户做了什么；用户点一下模式就刷一行
///      `reset-selection：已清空选择`，既看不懂又把真正的记录顶掉；
///   2. 页面跳转（`打开页面：…`）—— 用户自己点的页面，日志里没有记录价值。
///
/// 只过滤展示层，不影响任何功能与历史记录。
pub fn is_internal_noise(raw: &str) -> bool {
    let s = raw.trim();
    s.is_empty()
        || s.contains("reset-selection")
        || s.contains("confirm-pending")
        || s.starts_with("打开页面：")
}

/// 「字库牌子」最终结论行（2027-01-01）：所有读到字库牌子的路径（EDL / ADB 诊断日志）
/// 都用这一行收尾，配合操作日志的 level 4 高亮样式（大号加粗 + 主题金 + 竖色条）做到
/// 「非常显眼」。标题与 MiUfsProbe / EDL 同口径，如「三星 Samsung」。
///
/// 注意：这一行不能被 `friendly_line` 的术语表改坏（`字库：` 才会被替换成「存储芯片：」，
/// 中间的「牌」保证「字库牌子：」原样保留），`brand_highlight_line_survives_friendly_line`
/// 单测锁死这一点。
pub fn brand_highlight_line(title: &str, storage_type: &str) -> String {
    let title = title.trim();
    if title.is_empty() {
        return String::new();
    }
    let lower_type = storage_type.trim().to_ascii_lowercase();
    let ty = match lower_type.as_str() {
        "ufs" => "UFS",
        "emmc" => "eMMC",
        "" => "",
        other => other,
    };
    if ty.is_empty() {
        format!("★ 字库牌子：{title}")
    } else {
        format!("★ 字库牌子：{title}（{ty}）")
    }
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
    // 带「：」的协议整句（如 Sahara 设备信息 / 分区 LUN0-6：共 N 个分区）要在
    // 拆「命令：结果」之前先整句改写，否则会被拆成半截术语再拼回去。
    if let Some(plain) = rewrite_protocol_sentence(&s) {
        return plain;
    }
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
        let head = humanize(cmd);
        // 没登记的英文内部命令（含 - 或 _ 的 ASCII 标识符）不能原样甩给用户
        let head = if !head.is_empty()
            && head.chars().all(|c| c.is_ascii())
            && (head.contains('-') || head.contains('_') || head.starts_with("m:"))
        {
            "执行操作".to_string()
        } else {
            head
        };
        return format!("{}：{}", head, friendly_result);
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
        .replace("已自动执行 配置通道", "已自动完成配置")
        .replace("重新枚举", "重新识别")
        .replace(
            "当前固件包不是 OPPO/一加 VIP 包，已关闭 VIP 签名",
            "当前固件不需要专用签名，已自动关闭",
        )
        .replace(
            "当前引导不是 OPPO/一加 VIP 包，已关闭 VIP 签名",
            "当前引导不需要专用签名，已自动关闭",
        )
        .replace(
            "已识别 OPPO/一加 VIP 包，刷写时会自动使用对应签名",
            "已识别到专用签名，刷写时会自动使用",
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_terms_become_plain_words() {
        // 连接期整句已改成普通用户看得懂的短句（不再保留 Hello/Payload/NOP 等黑话）
        assert_eq!(humanize("Sahara 版本 3，发送 Hello Response"), "正在连接设备…");
        assert_eq!(humanize("Firehose 已配置"), "设备已连接");
        assert_eq!(humanize("LUN 0 读取失败"), "分区组 0 读取失败");
        assert_eq!(humanize("等待 Firehose 就绪（NOP 探测）…"), "正在连接设备…");
        // 术语表兜底仍然生效
        assert_eq!(humanize("Firehose 已就绪"), "刷机通道已就绪");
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
        // 底层原文：「打开 COM1 失败：参数错误。」——复述它对用户没用，
        // 但括号里要保留底层原因（被占用 / 拒绝访问 / 参数错误 …）。
        assert_eq!(
            failure_reason("打开 COM1 失败：参数错误。"),
            "串口打不开（参数错误。），请换一个端口，或检查设备驱动是否装好"
        );
        assert_eq!(
            failure_reason("打开 COM4 失败：请求的资源在使用中。；端口可能被其他程序占用（QFIL / QPST）"),
            "串口打不开（请求的资源在使用中。），请换一个端口，或检查设备驱动是否装好"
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
    fn scatter_and_preloader_are_plain_words() {
        assert_eq!(humanize("解析 scatter：boot.txt"), "解析 分区表文件：boot.txt");
        assert_eq!(humanize("目录里没找到 scatter 文件"), "目录里没找到 分区表文件");
        assert_eq!(
            humanize("请先在 scatter 里为 PRELOADER 分区指上正确的 preloader 镜像"),
            "请先在 分区表文件 里为 PRELOADER 分区指上正确的 预引导文件 镜像"
        );
    }

    #[test]
    fn internal_noise_is_dropped() {
        // 2026-12-20 实测会话日志：切一次模式就刷一行 reset-selection：已清空选择
        assert!(is_internal_noise("[Workbench] m:reset-selection：已清空选择"));
        assert!(is_internal_noise("reset-selection：已清空选择"));
        assert!(is_internal_noise("[Workbench] m:confirm-pending：等待再次点击确认"));
        assert!(is_internal_noise("打开页面：Logs"));
        assert!(is_internal_noise("   "));
        // 正常日志不能被误杀
        assert!(!is_internal_noise("正在读取 MTK 分区…"));
        assert!(!is_internal_noise("[Workbench] m:mtk-read-table：已读取 43 个分区"));
        assert!(!is_internal_noise("操作日志已清空"));
    }

    #[test]
    fn glossary_replaces_whole_words_only() {
        // beta-19.13 真机日志：READ_DATA 被 `DA → 引导文件` 从中间切开变成
        // 「READ_引导文件TA」。术语只能在词边界上替换。
        let out = humanize("Sahara READ_DATA 请求异常（重复/倒退 offset=186488，已传 194996 字节），已中止");
        assert!(
            !out.contains("引导文件TA"),
            "READ_DATA 被 DA 规则切坏了：{out}"
        );
        assert!(out.contains("读取引导数据"), "READ_DATA 应整体翻成中文：{out}");
        assert!(out.contains("设备引导"), "Sahara 仍应翻译：{out}");
        // 独立词 DA 照旧翻译
        assert_eq!(humanize("请先选 DA 文件（MTK_AllInOne_DA.bin）"), "请先选择 MTK 引导文件（MTK 引导文件）");
        // 探测未响应：整句改写成普通人能懂的话
        assert_eq!(
            humanize("Firehose 探测未响应（2s）：设备不在 Firehose 模式，切换为 Sahara 引导流程"),
            "设备未响应，正在改用引导方式连接…"
        );
    }

    /// 普通用户看得懂：常见剩余技术术语与内部命令都要翻成人话。
    #[test]
    fn remaining_jargon_and_internal_commands_are_plain() {
        assert_eq!(
            humanize("状态检测：设备处于 Sahara 模式，需要发送引导"),
            "设备已连接，正在发送引导文件…"
        );
        assert_eq!(
            humanize("Firehose 存储已就绪，可直接读取分区表"),
            "设备存储已就绪，可直接读取分区表"
        );
        // 原始字节数改成可读容量
        assert_eq!(
            humanize("LUN0 容量 123371257856 字节"),
            "存储容量 114.90 GB"
        );
        assert_eq!(humanize("容量 512 字节"), "容量 512 字节");
        assert_eq!(humanize("Programmer 传输完成"), "引导文件发送完成");
        assert_eq!(humanize("分区 LUN0-6：共 70 个分区"), "共读取到 70 个分区");
        // 以前没登记的界面命令（检查更新 / 上传日志 / 上报环境）不再原样显示英文
        assert_eq!(
            friendly_line("[Settings] update check：发现新版本 1.0.1"),
            "检查更新：发现新版本 1.0.1"
        );
        assert_eq!(
            friendly_line("[Settings] logs upload：已完成"),
            "上传日志：成功"
        );
        assert_eq!(
            friendly_line("[Settings] env report：已上报"),
            "上报环境信息：已上报"
        );
        assert_eq!(
            friendly_line("[Settings] api firmware：已获取 3 条官方固件入口"),
            "查看固件目录：已获取 3 条官方固件入口"
        );
        // 未知的英文内部命令兜底成「执行操作」，不能把英文标识符甩给用户
        assert_eq!(friendly_line("[Settings] mystery-tool：已完成"), "执行操作：成功");
        // 粉色主题色的日志名称（之前落到了「新颜色」）
        assert_eq!(
            friendly_line("[Settings] settings set accent pink：设置已保存"),
            "更换主题色为樱花粉：已保存"
        );
    }

    /// 真机回归（2026-12-26）：Y700-3 选错 8e5 的 prog_firehose_ddr.elf，
    /// BootROM 返回 0x29；日志要讲清「引导与设备不匹配」，而不是一串 UNKNOWN_STATUS。
    #[test]
    fn programmer_rejected_0x29_is_explained_with_chip_and_programmer() {
        let raw = "Programmer 传输失败，Sahara 状态：41 / 0x29 SAHARA_NAK_0x29（新版 BootROM 拒绝了这份引导文件）（设备：SM8650 (Snapdragon 8 Gen 3)；当前引导：prog_firehose_ddr.elf）。引导文件被设备拒绝：请核对所选引导是否与机型/芯片匹配（例如联想 Y700-3 用 Y700-3.melf，Y700 8e5 用对应的多镜像清单 XML），长按电源键重新进入 9008 后再试";
        let out = humanize(raw);
        assert!(out.contains("引导文件被设备拒绝"), "{out}");
        assert!(out.contains("0x29"), "{out}");
        assert!(out.contains("SM8650"), "{out}");
        assert!(out.contains("prog_firehose_ddr.elf"), "{out}");
        assert!(out.contains("Y700-3.melf"), "{out}");
        assert!(!out.contains("UNKNOWN_STATUS"), "{out}");
    }

    /// 回归（用户反馈「发送引导 / 读取分区表的日志很多没改」）：
    /// 这两个动作的协议原句要整句变成普通用户看得懂的中文，
    /// 且无论先 humanize 再 friendly_line（edl_job 路径）还是直接 friendly_line
    /// （控制台路径）结果都一致。
    #[test]
    fn send_programmer_and_read_gpt_logs_are_plain() {
        let cases = [
            ("检测设备当前通信状态…", "正在连接设备…"),
            ("状态检测：设备处于 Sahara 模式，需要发送引导", "设备已连接，正在发送引导文件…"),
            ("Sahara 版本 3，跳过命令态查询，直接传输 Programmer", "正在发送引导文件…"),
            ("Programmer 传输完成", "引导文件发送完成"),
            ("Firehose 已就绪（第 1 次 NOP，120 ms）", "设备已响应"),
            ("Firehose 已配置，Payload 1024 KiB", "设备已连接"),
            ("LUN0 容量 123371257856 字节", "存储容量 114.90 GB"),
            ("分区 LUN0-6：共 70 个分区", "共读取到 70 个分区"),
            ("OPPO VIP 1/5：等待请求并发送 Digest", "正在验证 VIP 签名（1/5）…"),
            ("OPPO VIP 原生协议初始化完成", "VIP 签名验证通过"),
            ("小米签名：尝试内置兼容签名 #2/5", "正在尝试兼容签名（2/5）…"),
            ("小米签名：第 2 个被接受", "设备已接受签名"),
            (
                "小米签名：第 1/5 个内置签名未通过（等待 Firehose ACK 超时），继续尝试下一个",
                "兼容签名 1/5 未通过，继续尝试下一个",
            ),
            ("小米签名：5 个内置兼容签名全部未通过", "内置兼容签名全部未通过"),
            ("发送 Firehose 重启命令：power reboot", "正在让设备重启…"),
        ];
        for (raw, expected) in cases {
            assert_eq!(friendly_line(raw), expected, "raw={raw}");
            assert_eq!(friendly_line(&humanize(raw)), expected, "先 humanize 再 friendly_line：{raw}");
        }
        assert_eq!(
            friendly_line("Sahara 设备信息：版本 3，Xiaomi，SM8550 (Snapdragon 8 Gen 2)，ID 0x12345678"),
            "已识别设备：Xiaomi SM8550 (Snapdragon 8 Gen 2)"
        );
        // 整条链路里不能再出现协议黑话
        for raw in [
            "状态检测：设备已处于 Firehose 模式，跳过引导传输",
            "Firehose 存储已配置，可直接读取分区表",
            "OPPO VIP 5/5：Configure",
            "小米签名：设备未应答 sig req（可能不支持或已认证）",
            "Sahara 第 1 阶段传输完成",
            "Sahara 进入第 2 阶段（版本 2），继续等待引导镜像 13",
            "已接管现有 OPPO VIP Firehose 会话（Digest 元数据为空）",
        ] {
            let out = friendly_line(raw);
            for bad in ["Sahara", "Firehose", "Hello", "NOP", "Payload", "LUN", "GPT", "RAW", "Digest", "Programmer", "Configure", "VIP Verify"] {
                assert!(!out.contains(bad), "日志仍含黑话 {bad}：{out}（raw={raw}）");
            }
        }
    }

    /// VIP 身份回退链日志（label=…，filename=…）不能原样甩给用户。
    #[test]
    fn vip_identity_logs_are_plain_chinese() {
        let cases = [
            ("VIP READ：label=PrimaryGPT，filename=gpt_main0.bin", "正在读取分区表（分区组 0）…"),
            ("VIP READ：label=PrimaryGPT，filename=gpt_main7.bin", "正在读取分区表（分区组 7）…"),
            ("VIP PROGRAM：label=BackupGPT，filename=gpt_backup3.bin", "正在写入分区表备份（分区组 3）…"),
            ("VIP PROGRAM：label=boot_a，filename=boot.img", "正在写入 boot_a 分区…"),
            ("VIP READ：label=vendor_b，无 filename", "正在读取 vendor_b 分区…"),
            ("VIP READ：尝试无标签身份", "正在读取分区数据…"),
            ("VIP READ：当前身份未通过，继续尝试", "正在换一种方式重试…"),
        ];
        for (raw, expected) in cases {
            assert_eq!(humanize(raw), expected, "raw={raw}");
        }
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

    #[test]
    fn brand_highlight_line_survives_friendly_line() {
        // 「字库牌子：」不能被术语表的「字库：→存储芯片：」改掉，★ 与最终牌子要原样进操作日志。
        let line = brand_highlight_line("三星 Samsung", "ufs");
        assert_eq!(line, "★ 字库牌子：三星 Samsung（UFS）");
        assert_eq!(friendly_line(&line), line);
        let emmc = brand_highlight_line("闪迪 SanDisk", "emmc");
        assert_eq!(emmc, "★ 字库牌子：闪迪 SanDisk（eMMC）");
        assert_eq!(friendly_line(&emmc), emmc);
        // 旧 EDL 原始日志行（「字库：」）仍按原术语表翻译成「存储芯片：」，但「字库牌子：」不受影响。
        assert_eq!(humanize("字库：SAMSUNG ufs"), "存储芯片：SAMSUNG ufs");
        assert_eq!(brand_highlight_line("", "ufs"), "");
    }

    #[test]
    fn adb_storage_brand_command_is_humanized() {
        assert_eq!(humanize("m:adb-storage-brand"), "用 ADB 读取字库牌子");
        assert_eq!(
            friendly_line("m:adb-storage-brand：正在读取诊断日志…"),
            "用 ADB 读取字库牌子：正在读取诊断日志…"
        );
    }
}
